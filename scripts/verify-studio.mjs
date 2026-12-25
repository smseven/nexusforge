// Real browser + subscribed CLI acceptance test (NEXUS_ENGINE, default claude). Host execution requires --host.
// --simulated checks the SOP UI without calling an LLM; it deliberately skips chat and labels the result.
// Install browser test tooling separately: npm install --prefix .nexus/browser-check --no-save playwright
import assert from 'node:assert/strict';
import { cp, mkdir, writeFile } from 'node:fs/promises';
import { spawn } from 'node:child_process';
import { resolve, delimiter, join } from 'node:path';
import { homedir } from 'node:os';
import { chromium } from '../.nexus/browser-check/node_modules/playwright/index.mjs';
import { chromeOptions, serverBinary, watchPage } from './lib/env.mjs';

const fixture = resolve('.nexus/studio-fixture');
const runtime = process.argv.includes('--host') ? 'host' : 'docker';
const engine = process.env.NEXUS_ENGINE ?? 'claude';
const simulated = process.argv.includes('--simulated');
await mkdir(fixture, { recursive: true });
for (const name of ['sops', 'skills', 'templates', 'engines.toml']) await cp(name, join(fixture, name), { recursive: true });
await writeFile(join(fixture, 'harness.toml'), `[sandbox]
runtime = "${runtime}"
image = "node:24-alpine"
network = "none"
allowed_commands = ["node"]
[guardrails]
blocked_paths = [".env", ".git"]
scan_secrets = true
[hooks.post_edit]
javascript = ["node --check {file}"]
[hooks]
pre_exit = ["node --test"]
[exit_criteria]
require_hooks_pass = true
max_self_heal_retries = 3
`);
await writeFile(join(fixture, 'sops/browser-fixture.yaml'), `id: browser-fixture
name: Browser acceptance fixture
description: Real AI approval and implementation browser test
roles:
  - { id: planner, name: Planner, title: Design, kind: orchestrator }
  - { id: human, name: Reviewer, title: Approve design, kind: human }
  - { id: builder, name: Builder, title: Implement and test, kind: agent }
  - { id: harness, name: Harness, title: Verify, kind: harness }
steps:
  - id: plan
    role: planner
    title: Design
    goal: Write design.md with the pure double function contract, test cases and file names. Also write main.html and sub.html as standalone static HTML mockups with inline CSS and no JavaScript or external resources. main.html must have an h1 with exact text Main design; sub.html must have an h1 with exact text Sub design. Keep each file under 30 lines. Say a short summary then finish. Do not implement code yet.
    handoff: [{ to: human, artifact: design.md }]
  - { id: approve, role: human, title: Review, gate: approval, goal: Review design.md and both mockups before approving., design_previews: [{ title: 메인 시안, path: main.html }, { title: 서브 시안, path: sub.html }], handoff: [{ to: builder, artifact: approved design }] }
  - id: build
    role: builder
    title: Implement and test
    goal: Read design.md. Write double.mjs and double.test.mjs using node:test and node:assert/strict for zero, negative and positive inputs. Run node --test and report the result. Do not use packages.
    verify: harness
  - { id: exit, role: harness, title: Final check, gate: exit }
`);
if (simulated) {
  await writeFile(join(fixture, 'sops/browser-fixture.sim.yaml'), JSON.stringify({ steps: {
    plan: { attempts: [[
      { write: { path: 'design.md', content: '# Simulated design\nA pure double(value) function with tests for zero, negative and positive values.\n' } },
      { write: { path: 'main.html', content: '<!doctype html><style>body{font-family:sans-serif;background:#f2f4f7;padding:32px}article{background:white;padding:24px;border-radius:16px}</style><article><h1>Main design</h1><p>Simulation fixture</p><button>Double</button></article>' } },
      { write: { path: 'sub.html', content: '<!doctype html><style>body{font-family:sans-serif;background:#f2f4f7;padding:32px}article{background:white;padding:24px;border-radius:16px}</style><article><h1>Sub design</h1><p>Simulation detail fixture</p></article>' } },
    ]] },
    build: { attempts: [[
      { write: { path: 'double.mjs', content: 'export const double = (n) => n * 2;\n' } },
      { write: { path: 'double.test.mjs', content: "import {test} from 'node:test'; import assert from 'node:assert/strict'; import {double} from './double.mjs'; test('double',()=>{for(const n of [0,-2,3])assert.equal(double(n),n*2)});\n" } },
      { run: 'node --test' },
    ]] },
  } }));
}
const serverEnv = { ...process.env, PATH: join(homedir(), '.local', 'bin') + delimiter + process.env.PATH,
  NEXUS_ROOT: fixture, NEXUS_DATA: join(fixture, 'data'), NEXUS_STUDIO: resolve('studio/out'), PORT: '4778', NEXUS_PACE_MS: '0' };
delete serverEnv.CLAUDECODE;
const server = spawn(serverBinary(), [], { windowsHide: true,
  env: serverEnv,
  stdio: ['ignore', 'pipe', 'pipe'],
});
server.stdout.on('data', (data) => process.stdout.write(data));
server.stderr.on('data', (data) => process.stderr.write(data));
let browser;
try {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch('http://127.0.0.1:4778/api/bootstrap')).ok) break; } catch {}
    await new Promise((done) => setTimeout(done, 100));
  }
  const probe = await fetch('http://127.0.0.1:4778/api/sandbox/status', {
    method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}',
  });
  assert(probe.ok, `Sandbox status request failed (${probe.status})`);
  const sandbox = await probe.json();
  assert.equal(sandbox.runtime, runtime);
  assert(sandbox.ready, sandbox.detail);
  browser = await chromium.launch(chromeOptions());
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  page.setDefaultTimeout(30_000);
  const errors = [];
  watchPage(page, errors);
  await page.goto('http://127.0.0.1:4778');
  await page.getByRole('tab', { name: 'SOP 실행', exact: true }).click();
  await page.getByLabel('SOP 선택').selectOption('app-delivery');
  await page.locator('.react-flow__node').nth(12).waitFor();
  assert.equal(await page.locator('.react-flow__node').count(), 13);
  await page.screenshot({ path: '.nexus/studio-roles.png', fullPage: true });
  await page.getByLabel('SOP 선택').selectOption('browser-fixture');
  await page.getByLabel('SOP AI 엔진 선택').selectOption(simulated ? '' : engine);
  await page.getByLabel('목표', { exact: true }).fill('Implement a pure double(value) function and test zero, negative and positive numbers. No dependencies. Follow the design approval gate.');
  await page.getByRole('button', { name: '실행', exact: true }).click();
  await page.locator('.approval').waitFor({ timeout: 240_000 });
  await page.frameLocator('iframe[title="메인 시안"]').getByRole('heading', { name: 'Main design', exact: true }).waitFor();
  await page.getByRole('button', { name: '서브 시안', exact: true }).click();
  await page.frameLocator('iframe[title="서브 시안"]').getByRole('heading', { name: 'Sub design', exact: true }).waitFor();
  await page.getByRole('button', { name: '모바일 폭', exact: true }).click();
  assert((await page.locator('.design-frame').boundingBox()).width <= 390);
  await page.screenshot({ path: '.nexus/studio-design-review.png', fullPage: true });
  // 오류·잘린 파일·악성 HTML은 브라우저 응답 fixture로 확인한다. 실제 AI 산출물과 별개다.
  const subFile = '**/file?path=sub.html';
  await page.route(subFile, (route) => route.fulfill({ status: 404, json: { error: '파일이 없습니다' } }));
  await page.getByRole('button', { name: '메인 시안', exact: true }).click();
  await page.getByRole('button', { name: '서브 시안', exact: true }).click();
  await page.getByText('서브 시안을 볼 수 없습니다', { exact: true }).waitFor();
  await page.unroute(subFile);
  await page.route(subFile, (route) => route.fulfill({ json: { path: 'sub.html', content: '<h1>Partial</h1>', truncated: true } }));
  await page.getByRole('button', { name: '다시 불러오기', exact: true }).click();
  await page.getByText(/시안 파일이 너무 큽니다/).waitFor();
  await page.unroute(subFile);
  const probes = [];
  page.on('request', (request) => { if (request.url().includes('design-probe')) probes.push(request); });
  // Chrome 은 CSP 가 막을 CSS 배경 그림에도 request 이벤트를 낸다. CSP 로 막혀 나가지 않은 것('csp')만 빼고 모두 새어 나간 것으로 본다.
  const leakedProbes = () => probes.filter((request) => request.failure()?.errorText !== 'csp').map((request) => request.url());
  await page.route(subFile, (route) => route.fulfill({ json: { path: 'sub.html', truncated: false, content:
    '<!doctype html><html><head><meta http-equiv="refresh" content="0;url=https://design-probe.invalid"><style>body{background-image:url(https://design-probe.invalid/css)}</style></head><body><h1>Safe fixture</h1><script>parent.document.body.innerHTML="owned"</script><img src="https://design-probe.invalid/image" onerror="alert(1)"><iframe src="https://design-probe.invalid/frame"></iframe><a href="https://design-probe.invalid/link">Link</a><form action="https://design-probe.invalid/post"><button>Send</button></form></body></html>' } }));
  await page.getByRole('button', { name: '다시 불러오기', exact: true }).click();
  const safeFrame = page.frameLocator('iframe[title="서브 시안"]');
  await safeFrame.getByRole('heading', { name: 'Safe fixture' }).waitFor();
  assert.equal(await safeFrame.locator('script, iframe, form[action], a[href], img[src], [onerror], meta[http-equiv="refresh"]').count(), 0);
  assert.equal(await page.locator('.design-frame').getAttribute('sandbox'), '');
  await safeFrame.getByText('Link', { exact: true }).click();
  await safeFrame.getByRole('button', { name: 'Send', exact: true }).click();
  await page.waitForTimeout(500);
  assert.deepEqual(leakedProbes(), []);
  await page.unroute(subFile);
  await page.getByRole('button', { name: '메인 시안', exact: true }).click();
  assert.equal(await page.locator('.st-pending').count(), 2);
  const timerBefore = await page.getByRole('timer').textContent();
  await page.getByRole('tab', { name: '산출물', exact: true }).click();
  await page.getByRole('button', { name: /design\.md/ }).click();
  assert((await page.locator('.file-content').textContent()).length > 30);
  await page.screenshot({ path: '.nexus/studio-approval.png', fullPage: true });
  await page.getByRole('tab', { name: /타임라인/ }).click();
  // 승인 대기에서 멈춘 뒤 재개하면 같은 단계의 승인을 다시 요청해야 한다.
  await page.getByRole('button', { name: '중단', exact: true }).click();
  await page.locator('.run-status.rs-stopped').waitFor({ timeout: 30_000 });
  assert.equal(await page.locator('.approval').count(), 0);
  assert.equal(await page.locator('.st-pending').count(), 3);
  const paused = await page.getByRole('timer').textContent();
  await page.waitForTimeout(1200);
  assert.equal(await page.getByRole('timer').textContent(), paused);
  await page.screenshot({ path: '.nexus/studio-stopped.png', fullPage: true });
  await page.getByRole('button', { name: '재개', exact: true }).click();
  await page.locator('.approval').waitFor({ timeout: 30_000 });
  await page.frameLocator('iframe[title="메인 시안"]').getByRole('heading', { name: 'Main design', exact: true }).waitFor();
  assert.equal(await page.locator('.react-flow__node').count(), 4);
  await page.locator('.approval').getByRole('button', { name: '승인', exact: true }).click();
  await page.locator('.run-status.rs-completed').waitFor({ timeout: 300_000 });
  assert.notEqual(await page.getByRole('timer').textContent(), timerBefore);
  const frozen = await page.getByRole('timer').textContent();
  await page.waitForTimeout(1200);
  assert.equal(await page.getByRole('timer').textContent(), frozen);
  await page.screenshot({ path: '.nexus/studio-completed.png', fullPage: true });
  if (!simulated) {
    await page.getByRole('tab', { name: '대화형 개발', exact: true }).click();
    await page.getByLabel('AI 엔진 선택', { exact: true }).selectOption(engine);
    await page.getByLabel('지시 입력').fill('Write square.mjs exporting square(n), and square.test.mjs testing square(0), square(2), square(-3) with node:test. Run node --test and report actual results. No dependencies.');
    await page.getByRole('button', { name: '보내기', exact: true }).click();
    await page.getByRole('button', { name: '중단', exact: true }).waitFor();
    await page.getByRole('button', { name: '보내기', exact: true }).waitFor({ timeout: 300_000 });
    assert.equal(await page.locator('.bubble-error').count(), 0);
    // 상태 줄에 이 실행의 엔진과, 그 CLI 가 답과 함께 알려 준 모델이 보인다.
    const badge = (await page.locator('.badge-engine').textContent()) ?? '';
    assert.match(badge, /^엔진 · .+ · (?!모델 미확인)\S+$/, badge);
    await page.getByRole('tab', { name: '파일', exact: true }).click();
    await page.getByRole('button', { name: /square\.test\.mjs/ }).waitFor();
    await page.screenshot({ path: '.nexus/studio-chat.png', fullPage: true });
  }
  assert.deepEqual(errors, []);
  console.log(`PASS: ${simulated ? 'SIMULATED SOP (no LLM; chat not tested)' : `real ${engine} SOP and chat (engine · model badge)`}, main/sub design review, missing/truncated artifacts, HTML isolation, stop/resume, human approval and completion; no browser errors.`);
} finally {
  await browser?.close();
  server.kill();
}
