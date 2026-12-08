// Real browser + subscribed CLI acceptance test. Host execution requires --host.
// Install browser test tooling separately: npm install --prefix .nexus/browser-check --no-save playwright
import assert from 'node:assert/strict';
import { cp, mkdir, writeFile } from 'node:fs/promises';
import { spawn } from 'node:child_process';
import { resolve, delimiter, join } from 'node:path';
import { homedir } from 'node:os';
import { chromium } from '../.nexus/browser-check/node_modules/playwright/index.mjs';

const fixture = resolve('.nexus/studio-fixture');
const runtime = process.argv.includes('--host') ? 'host' : 'docker';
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
    goal: Write design.md with the pure double function contract, test cases and file names. Say a short summary then finish. Do not implement code yet.
    handoff: [{ to: human, artifact: design.md }]
  - { id: approve, role: human, title: Review, gate: approval, goal: Review design.md before approving., handoff: [{ to: builder, artifact: approved design }] }
  - id: build
    role: builder
    title: Implement and test
    goal: Read design.md. Write double.mjs and double.test.mjs using node:test and node:assert/strict for zero, negative and positive inputs. Run node --test and report the result. Do not use packages.
    verify: harness
  - { id: exit, role: harness, title: Final check, gate: exit }
`);
const serverEnv = { ...process.env, PATH: join(homedir(), '.local', 'bin') + delimiter + process.env.PATH,
  NEXUS_ROOT: fixture, NEXUS_DATA: join(fixture, 'data'), NEXUS_STUDIO: resolve('studio/out'), PORT: '4778', NEXUS_PACE_MS: '0' };
delete serverEnv.CLAUDECODE;
const server = spawn(resolve('target/debug/nexusforge.exe'), [], { windowsHide: true,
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
  browser = await chromium.launch({ headless: true, executablePath: 'C:/Program Files/Google/Chrome/Application/chrome.exe' });
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('http://127.0.0.1:4778');
  await page.getByRole('tab', { name: 'SOP 실행', exact: true }).click();
  await page.getByLabel('SOP 선택').selectOption('app-delivery');
  await page.locator('.react-flow__node').nth(10).waitFor();
  assert.equal(await page.locator('.react-flow__node').count(), 11);
  await page.screenshot({ path: '.nexus/studio-roles.png', fullPage: true });
  await page.getByLabel('SOP 선택').selectOption('browser-fixture');
  await page.getByLabel('SOP AI 엔진 선택').selectOption('claude');
  await page.getByLabel('목표', { exact: true }).fill('Implement a pure double(value) function and test zero, negative and positive numbers. No dependencies. Follow the design approval gate.');
  await page.getByRole('button', { name: '실행', exact: true }).click();
  await page.locator('.approval').waitFor({ timeout: 240_000 });
  assert.equal(await page.locator('.st-pending').count(), 2);
  const timerBefore = await page.getByRole('timer').textContent();
  await page.getByRole('button', { name: '산출물', exact: true }).click();
  await page.getByRole('button', { name: /design\.md/ }).click();
  assert((await page.locator('.file-content').textContent()).length > 30);
  await page.screenshot({ path: '.nexus/studio-approval.png', fullPage: true });
  await page.getByRole('button', { name: /타임라인/ }).click();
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
  assert.equal(await page.locator('.react-flow__node').count(), 4);
  await page.locator('.approval').getByRole('button', { name: '승인', exact: true }).click();
  await page.locator('.run-status.rs-completed').waitFor({ timeout: 300_000 });
  assert.notEqual(await page.getByRole('timer').textContent(), timerBefore);
  const frozen = await page.getByRole('timer').textContent();
  await page.waitForTimeout(1200);
  assert.equal(await page.getByRole('timer').textContent(), frozen);
  await page.screenshot({ path: '.nexus/studio-completed.png', fullPage: true });
  await page.getByRole('tab', { name: '대화형 개발', exact: true }).click();
  await page.getByLabel('AI 엔진 선택', { exact: true }).selectOption('claude');
  await page.getByLabel('지시 입력').fill('Write square.mjs exporting square(n), and square.test.mjs testing square(0), square(2), square(-3) with node:test. Run node --test and report actual results. No dependencies.');
  await page.getByRole('button', { name: '보내기', exact: true }).click();
  await page.getByRole('button', { name: '중단', exact: true }).waitFor();
  await page.getByRole('button', { name: '보내기', exact: true }).waitFor({ timeout: 300_000 });
  assert.equal(await page.locator('.bubble-error').count(), 0);
  await page.getByRole('button', { name: '파일', exact: true }).click();
  await page.getByRole('button', { name: /square\.test\.mjs/ }).waitFor();
  await page.screenshot({ path: '.nexus/studio-chat.png', fullPage: true });
  assert.deepEqual(errors, []);
  console.log('PASS: role graph, artifact review, stop and resume at approval, human approval, completed timer freeze, real AI chat and output files; no browser errors.');
} finally {
  await browser?.close();
  server.kill();
}
