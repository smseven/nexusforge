// Real CLI acceptance of the mobile one-stop SOP (PRD → design approval → app → store package → release approval).
// Uses the SOP's recommended harness preset, exactly as Studio applies it. Host execution is opt-in with --host;
// the project harness.toml is never changed. The design and release approvals are answered only for this fixture.
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';

const base = process.env.NEXUS_URL ?? 'http://127.0.0.1:4777';
const engine = process.env.NEXUS_ENGINE ?? 'claude';
const host = process.argv.includes('--host');

async function api(path, body) {
  const response = await fetch(base + path, body === undefined ? {} : {
    method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body),
  });
  const data = await response.json();
  assert(response.ok, `${path}: ${JSON.stringify(data)}`);
  return data;
}

async function stream(id, accept) {
  const response = await fetch(`${base}/api/runs/${id}/events`, { signal: AbortSignal.timeout(3_600_000) });
  assert(response.ok);
  const events = [];
  let buffer = '';
  const decoder = new TextDecoder();
  const reader = response.body.getReader();
  try {
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true }).replaceAll('\r\n', '\n');
      let boundary;
      while ((boundary = buffer.indexOf('\n\n')) >= 0) {
        const frame = buffer.slice(0, boundary);
        buffer = buffer.slice(boundary + 2);
        const payload = frame.split('\n').filter((line) => line.startsWith('data:')).map((line) => line.slice(5).trim()).join('\n');
        if (!payload) continue;
        const event = JSON.parse(payload);
        events.push(event);
        if (['step.started', 'approval.requested', 'hook.result', 'circuit.open', 'run.failed', 'run.completed'].includes(event.type)) {
          const extra = event.type === 'hook.result' ? (event.result.passed ? 'passed' : 'FAILED') : (event.reason ?? '');
          console.log(new Date().toISOString().slice(11, 19), event.type, event.stepId ?? '', extra);
        }
        if (await accept(event, events)) return events;
      }
    }
    throw new Error('Event stream closed before terminal event');
  } finally { await reader.cancel(); }
}

async function readFile(runId, path) {
  const { files } = await api(`/api/runs/${runId}/files`);
  assert(files.some((file) => file.path === path), `Missing artifact: ${path}`);
  const file = await api(`/api/runs/${runId}/file?path=${encodeURIComponent(path)}`);
  assert(file.content.trim().length > 30, `Artifact too short: ${path}`);
  return file.content;
}

const { sops, harnessPresets } = await api('/api/bootstrap');
const sop = sops.find((s) => s.id === 'mobile-app');
assert(sop?.harness_preset, 'mobile-app SOP with a recommended harness preset');
assert(harnessPresets.some((p) => p.id === sop.harness_preset));
const generated = await api('/api/harness/generate', { presets: [sop.harness_preset], level: 'standard' });
const harnessToml = host ? generated.toml.replace(/runtime\s*=\s*"docker"/, 'runtime = "host"') : generated.toml;
assert(/tsx\s*=\s*\[\]/.test(harnessToml), 'generated harness keeps the explicit "no JSX check" entry');
const status = await api('/api/sandbox/status', { harnessToml });
assert(status.ready, status.detail);
assert.equal(status.runtime, host ? 'host' : 'docker');
console.log(`Explicit test runtime: ${status.runtime}; engine: ${engine}; harness: ${sop.harness_preset}`);

const report = { runtime: status.runtime, engine, started: new Date().toISOString(), reviewed: {} };
try {
  const { runId } = await api('/api/runs', { sopId: 'mobile-app', engine, harnessToml,
    goal: `End-to-end acceptance fixture; keep every document under 40 lines. PRD: "물 마시기" mobile app for iOS and Android. `
      + `The user taps one button to log a glass of water; the home screen shows today's count against a daily goal (default 8, editable 1-20) `
      + `and a history screen shows the last 7 days. Data stays on the device, no login, no server, no notifications. `
      + `A new day starts at local midnight. Design stack: Expo (React Native) + TypeScript + expo-router. Do not deploy anything.` });
  report.runId = runId;
  report.events = await stream(runId, async (event, events) => {
    if (event.type === 'approval.requested') {
      const paths = event.stepId === 'approve-design'
        ? ['docs/requirements.md', 'docs/ux.md', 'docs/architecture.md', 'docs/design/main.html', 'docs/design/sub.html']
        : ['docs/release.md', 'store/metadata.json', 'docs/privacy.md', 'docs/qa.md'];
      for (const path of paths) report.reviewed[path] = (await readFile(runId, path)).slice(0, 400);
      if (event.stepId === 'approve-design') {
        assert.deepEqual(event.designPreviews?.map((preview) => preview.path), ['docs/design/main.html', 'docs/design/sub.html']);
        assert(!events.some((e) => e.type === 'step.started' && e.stepId === 'core'), 'no implementation before design approval');
      }
      console.log('Reviewed fixture artifacts:', paths.join(', '));
      await api(`/api/runs/${runId}/approval`, { stepId: event.stepId, approved: true });
    }
    return event.type === 'run.completed' || event.type === 'run.failed';
  });
  assert.equal(report.events.at(-1).type, 'run.completed', report.events.at(-1).reason);
  assert(report.events.some((e) => e.type === 'exit.checked' && e.met));
  const { files, workspace } = await api(`/api/runs/${runId}/files`);
  report.workspace = workspace;
  report.files = files.map((f) => f.path);
  for (const path of ['package.json', 'tsconfig.json', 'app.json', 'eas.json', '.github/workflows/mobile-ci.yml',
    'store/metadata.json', 'store/screenshots.md', 'docs/privacy.md', 'docs/release.md', 'docs/delivery.md', 'release.test.ts']) {
    assert(report.files.includes(path), `Missing ${path}`);
  }
  assert(report.files.some((p) => /^app\/.+\.tsx$/.test(p)), 'screens under app/');
  assert(report.files.some((p) => /^src\/domain\/.+\.test\.ts$/.test(p)), 'tested domain logic');
  const app = JSON.parse(await readFile(runId, 'app.json'));
  assert(app.expo?.ios?.bundleIdentifier && app.expo?.android?.package, 'bundle ids in app.json');
  const eas = JSON.parse(await readFile(runId, 'eas.json'));
  for (const profile of ['development', 'preview', 'production']) assert(eas.build?.[profile], `eas.json ${profile}`);
  const ci = await readFile(runId, '.github/workflows/mobile-ci.yml');
  assert(/EXPO_TOKEN/.test(ci) && !/EXPO_TOKEN\s*:\s*['"]?[A-Za-z0-9_-]{20,}/.test(ci), 'CI reads EXPO_TOKEN from secrets only');
  assert(!report.events.some((e) => e.type === 'tool.command' && /\beas\s+(build|submit)|git push/.test(e.command) && e.exitCode === 0),
    'the agent never builds, submits or pushes');
  report.passed = true;
} finally {
  report.finished = new Date().toISOString();
  await mkdir('.nexus', { recursive: true });
  await writeFile('.nexus/mobile-verification.json', JSON.stringify(report, null, 2));
}
console.log('PASS: mobile SOP design approval, app, tests, privacy, store package, release approval, exit criteria. Report: .nexus/mobile-verification.json');
