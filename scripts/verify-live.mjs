// Real CLI smoke test. Uses subscribed CLI authentication through the server.
// Host execution is opt-in for this fixture; project harness.toml is never changed.
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';

const base = process.env.NEXUS_URL ?? 'http://127.0.0.1:4777';
const engine = process.env.NEXUS_ENGINE ?? 'claude';
const host = process.argv.includes('--host');
// Run this through the same post-edit hook as syntax checks, in both SOP and chat.
const containerCheck = "test -f /.dockerenv && test \"$PWD\" = /workspace";
const postEdit = [...(host ? [] : [containerCheck]), 'node --check {file}'];
const harnessToml = `[sandbox]
runtime = "${host ? 'host' : 'docker'}"
image = "node:24-alpine"
network = "none"
allowed_commands = ["node"]
timeout_ms = 30000
[guardrails]
blocked_paths = [".env", ".git"]
scan_secrets = true
[hooks.post_edit]
javascript = ${JSON.stringify(postEdit)}
[hooks]
pre_exit = ["node --test"]
[exit_criteria]
require_hooks_pass = true
max_self_heal_retries = 3
`;

async function api(path, body) {
  const response = await fetch(base + path, body === undefined ? {} : {
    method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body),
  });
  const data = await response.json();
  assert(response.ok, `${path}: ${JSON.stringify(data)}`);
  return data;
}

async function stream(id, accept) {
  const response = await fetch(`${base}/api/runs/${id}/events`, { signal: AbortSignal.timeout(900_000) });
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
        if (['step.started', 'approval.requested', 'engine.call', 'turn.failed', 'run.failed', 'run.completed'].includes(event.type)) {
          console.log(id, event.type, event.stepId ?? '', event.reason ?? '');
        }
        if (await accept(event, events)) return events;
      }
    }
    throw new Error('Event stream closed before terminal event');
  } finally { await reader.cancel(); }
}

const status = await api('/api/sandbox/status', { harnessToml });
assert(status.ready, status.detail);
assert.equal(status.runtime, host ? 'host' : 'docker');
console.log(`Explicit test runtime: ${status.runtime}; engine: ${engine}`);
const report = { runtime: status.runtime, engine, started: new Date().toISOString() };
try {
  const { runId } = await api('/api/runs', { sopId: 'app-delivery', engine, harnessToml,
    goal: `This is a small real-engine end-to-end acceptance fixture. PRD: create an offline browser counter app showing 0, with an accessible Increment button increasing by one. Design stack: plain HTML/CSS and browser JavaScript ES modules; no packages or external resources, no server required. Coding convention: readable camelCase, no inline event handlers. Put increment(value) in counter.mjs and use it in index.html; QA writes counter.test.mjs using node:test covering increment(0), increment(1), negative values. Each role must keep artifacts concise (under 40 lines of docs each). Read upstream artifacts and only perform your assigned step. Backend role implements the shared counter module. Frontend integrates it with the page. QA must run node --test. Release must run node --test and document node --run usage only if package.json exists; otherwise document a static HTTP server command for a user's installed tooling without running a persistent server. Do not deploy anything. Explain actual evidence and limitations.` });
  report.runId = runId;
  report.sopEvents = await stream(runId, async (event, events) => {
    if (event.type === 'approval.requested') {
      // This decision is scoped to this known smoke fixture, never to user projects.
      const { files } = await api(`/api/runs/${runId}/files`);
      assert.deepEqual(event.designPreviews?.map((preview) => preview.path), ['docs/design/main.html', 'docs/design/sub.html']);
      for (const path of ['docs/requirements.md', 'docs/architecture.md', 'docs/ux.md', ...event.designPreviews.map((preview) => preview.path)]) {
        assert(files.some((file) => file.path === path), `Missing design artifact: ${path}`);
        const file = await api(`/api/runs/${runId}/file?path=${encodeURIComponent(path)}`);
        assert(file.content.trim().length > 30);
        assert.equal(file.truncated, false);
        console.log('Reviewed fixture design:', path, file.content.slice(0, 300));
      }
      assert(!events.some((e) => e.type === 'step.started' && e.stepId === 'backend'));
      await api(`/api/runs/${runId}/approval`, { stepId: event.stepId, approved: true });
    }
    return event.type === 'run.completed' || event.type === 'run.failed';
  });
  assert.equal(report.sopEvents.at(-1).type, 'run.completed');
  assert(report.sopEvents.some((e) => e.type === 'approval.resolved' && e.approved));
  assert(report.sopEvents.some((e) => e.type === 'exit.checked' && e.met));
  assert(report.sopEvents.filter((e) => e.type === 'engine.call' && e.ok).length >= 9);
  const finalFiles = await api(`/api/runs/${runId}/files`);
  report.workspace = finalFiles.workspace;
  assert(finalFiles.files.some((f) => f.path === 'index.html'));

  const session = await api('/api/chat', { engine, harnessToml });
  report.sessionId = session.sessionId;
  await api(`/api/chat/${session.sessionId}/messages`, {
    text: 'Create double.mjs exporting function double(value) returning value * 2, create double.test.mjs using node:test and node:assert/strict for zero, negative and positive values. Run node --test and report the actual result. Use no dependencies. This is an end-to-end acceptance fixture.',
  });
  report.chatEvents = await stream(session.sessionId, (event) => event.type === 'step.completed');
  assert(!report.chatEvents.some((e) => e.type === 'turn.failed'));
  assert(report.chatEvents.some((e) => e.type === 'tool.command' && e.exitCode === 0 && e.command.includes('--test')));
  assert(report.chatEvents.some((e) => e.type === 'hook.result' && e.result.passed));
  if (!host) {
    for (const events of [report.sopEvents, report.chatEvents]) {
      assert(events.some((e) => e.type === 'hook.result' && e.result.passed
        && e.result.commands.some((cmd) => cmd.command === containerCheck && cmd.exit_code === 0)),
      'Missing successful Docker workspace check');
    }
  }

  const rejected = await api('/api/runs', { sopId: 'fullstack-feature', engine, harnessToml,
    goal: 'Approval rejection smoke fixture. Planning and analysis only: write a concise design.md for a pure increment function, then request human approval. Do not implement anything before approval.' });
  report.rejectedRunId = rejected.runId;
  report.rejectionEvents = await stream(rejected.runId, async (event) => {
    if (event.type === 'approval.requested') await api(`/api/runs/${rejected.runId}/approval`, { stepId: event.stepId, approved: false });
    return event.type === 'run.failed' || event.type === 'run.completed';
  });
  assert.equal(report.rejectionEvents.at(-1).type, 'run.failed');
  assert(!report.rejectionEvents.some((e) => e.type === 'step.started' && e.stepId === 'implement'));
  report.passed = true;
} finally {
  report.finished = new Date().toISOString();
  await mkdir('.nexus', { recursive: true });
  await writeFile('.nexus/live-verification.json', JSON.stringify(report, null, 2));
}
console.log('PASS: live SOP approval/completion, chat development, approval rejection. Report: .nexus/live-verification.json');
