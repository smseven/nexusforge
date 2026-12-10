// Real browser + subscribed CLI acceptance test for working on an existing repository.
// A sample git repository is attached in chat mode and in SOP mode; the agent changes it, a human
// reviews the diff in the "변경" tab and commits it to a nexus/<run id> branch. Host execution requires --host.
// Install browser test tooling separately: npm install --prefix .nexus/browser-check --no-save playwright
import assert from 'node:assert/strict';
import { cp, mkdir, rm, writeFile } from 'node:fs/promises';
import { execFileSync, spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { resolve, delimiter, join } from 'node:path';
import { homedir } from 'node:os';
import { chromium } from '../.nexus/browser-check/node_modules/playwright/index.mjs';

const fixture = resolve('.nexus/repo-fixture');
const sample = join(fixture, 'sample-repo');
const runtime = process.argv.includes('--host') ? 'host' : 'docker';
const git = (...args) => execFileSync('git', ['-C', sample, ...args], { encoding: 'utf8' }).trim();

await rm(fixture, { recursive: true, force: true });
await mkdir(join(sample, 'src'), { recursive: true });
await mkdir(join(sample, 'test'), { recursive: true });
for (const name of ['sops', 'skills', 'templates', 'engines.toml']) await cp(name, join(fixture, name), { recursive: true });
await writeFile(join(fixture, 'harness.toml'), `[sandbox]
runtime = "${runtime}"
image = "node:24-alpine"
network = "none"
allowed_commands = ["node"]
[guardrails]
blocked_paths = [".env"]
scan_secrets = true
[hooks.post_edit]
javascript = ["node --check {file}"]
[hooks]
pre_exit = ["node --test"]
[exit_criteria]
require_hooks_pass = true
max_self_heal_retries = 3
`);
await writeFile(join(fixture, 'sops/repo-fixture.yaml'), `id: repo-fixture
name: Existing repository fixture
description: Real AI change to an existing repository with design approval
roles:
  - { id: planner, name: Planner, title: Plan the change, kind: orchestrator }
  - { id: human, name: Reviewer, title: Approve plan, kind: human }
  - { id: builder, name: Builder, title: Implement and test, kind: agent }
  - { id: harness, name: Harness, title: Verify, kind: harness }
steps:
  - id: plan
    role: planner
    title: Plan
    goal: Read the existing source and test files. Write plan.md naming the files to change and the test cases to add. Do not change code yet.
    handoff: [{ to: human, artifact: plan.md }]
  - { id: approve, role: human, title: Review, gate: approval, goal: Review plan.md before approving., handoff: [{ to: builder, artifact: approved plan }] }
  - id: build
    role: builder
    title: Implement and test
    goal: Read plan.md and the existing files. Make the change in the existing files following their style, add the tests, run node --test and report the result. Do not use packages.
    verify: harness
  - { id: exit, role: harness, title: Final check, gate: exit }
`);
// 기존 코드와 테스트가 있는 작은 저장소. 무시되는 폴더와 커밋되지 않은 변경도 하나씩 둔다.
await writeFile(join(sample, '.gitignore'), 'node_modules/\n');
await writeFile(join(sample, 'src/math.mjs'), `// 작은 계산 모듈
export function add(a, b) {
  return a + b;
}
`);
await writeFile(join(sample, 'test/math.test.mjs'), `import assert from 'node:assert/strict';
import { test } from 'node:test';

import { add } from '../src/math.mjs';

test('add: 두 수를 더한다', () => {
  assert.equal(add(2, 3), 5);
  assert.equal(add(-1, 1), 0);
});
`);
await writeFile(join(sample, 'README.md'), '# sample\n');
execFileSync('git', ['init', '-q', '-b', 'main', sample]);
git('config', 'user.name', 'NexusForge Fixture');
git('config', 'user.email', 'fixture@example.invalid');
git('config', 'commit.gpgsign', 'false');
git('add', '-A');
git('commit', '-q', '-m', 'first');
await writeFile(join(sample, 'README.md'), '# sample\n\nuncommitted note\n');
const head = git('rev-parse', 'HEAD');

const serverEnv = { ...process.env, PATH: join(homedir(), '.local', 'bin') + delimiter + process.env.PATH,
  NEXUS_ROOT: fixture, NEXUS_DATA: join(fixture, 'data'), NEXUS_STUDIO: resolve('studio/out'), PORT: '4779', NEXUS_PACE_MS: '0' };
delete serverEnv.CLAUDECODE;
const server = spawn(resolve('target/debug/nexusforge.exe'), [], { windowsHide: true, env: serverEnv, stdio: ['ignore', 'pipe', 'pipe'] });
server.stdout.on('data', (data) => process.stdout.write(data));
server.stderr.on('data', (data) => process.stderr.write(data));

/** 원본 저장소는 그대로여야 한다: 같은 브랜치와 커밋, 건드리지 않은 작업 트리. */
function assertSourceUntouched() {
  assert.equal(git('rev-parse', 'HEAD'), head);
  assert.equal(git('rev-parse', '--abbrev-ref', 'HEAD'), 'main');
  assert.equal(git('status', '--porcelain'), 'M README.md');
}
const branches = () => git('branch', '--list', 'nexus/*', '--format=%(refname:short)').split('\n').filter(Boolean);

let browser;
try {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch('http://127.0.0.1:4779/api/bootstrap')).ok) break; } catch {}
    await new Promise((done) => setTimeout(done, 100));
  }
  const probe = await fetch('http://127.0.0.1:4779/api/sandbox/status', {
    method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}',
  });
  const sandbox = await probe.json();
  assert.equal(sandbox.runtime, runtime);
  assert(sandbox.ready, sandbox.detail);
  // 시작 전 확인은 가져올 지점과 스택에 맞는 하네스 프리셋을 알려 준다(이 저장소 자신은 Rust).
  const inspected = await (await fetch('http://127.0.0.1:4779/api/repo/inspect', {
    method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ path: resolve('.') }),
  })).json();
  assert(inspected.repo.base && inspected.stacks.includes('rust') && inspected.presets.includes('rust'), JSON.stringify(inspected));
  // 저장소가 아닌 폴더는 거절한다.
  const refused = await fetch('http://127.0.0.1:4779/api/chat', {
    method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ engine: 'claude', repoPath: fixture + '/sops' }),
  });
  assert.equal(refused.status, 400);

  browser = await chromium.launch({ headless: true, executablePath: 'C:/Program Files/Google/Chrome/Application/chrome.exe' });
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const tab = (name) => page.locator('nav.tabs').getByRole('button', { name });
  await page.goto('http://127.0.0.1:4779');

  // 1) 대화형 개발: 기존 저장소에 함수와 테스트를 추가한다.
  await page.getByRole('tab', { name: '대화형 개발', exact: true }).click();
  await page.getByLabel('AI 엔진 선택', { exact: true }).selectOption('claude');
  // 시작하기 전에 저장소를 확인해 보여 준다. 쓸 수 없는 경로면 지시를 보내기 전에 알려 준다.
  await page.getByLabel('기존 저장소 경로').fill(join(sample, 'src'));
  await page.locator('.badge-repo.is-bad', { hasText: '최상위 폴더' }).waitFor();
  assert(await page.getByLabel('지시 입력').isDisabled(), '쓸 수 없는 저장소 경로로는 시작할 수 없다');
  await page.getByLabel('기존 저장소 경로').fill(sample);
  const checked = page.locator('.badge-repo', { hasText: '저장소 확인됨' });
  await checked.waitFor();
  assert((await checked.textContent()).includes('main') && (await checked.textContent()).includes('1개는 제외'));
  assert.deepEqual(execFileSync('git', ['-C', sample, 'worktree', 'list'], { encoding: 'utf8' }).trim().split('\n').length, 1, '확인만으로는 아무것도 만들지 않는다');
  await page.getByLabel('지시 입력').fill('Add a multiply(a, b) function to the existing src/math.mjs and add tests for it to the existing test/math.test.mjs. Keep the existing add function and its test. Run node --test and report the actual result. No dependencies.');
  await page.getByRole('button', { name: '보내기', exact: true }).click();
  await page.getByRole('button', { name: '중단', exact: true }).waitFor();
  await page.getByRole('button', { name: '보내기', exact: true }).waitFor({ timeout: 300_000 });
  assert.equal(await page.locator('.bubble-error').count(), 0);
  await page.locator('.badge-repo').waitFor();
  assert.deepEqual(branches(), [], '에이전트의 작업만으로는 브랜치가 생기지 않는다');
  // 커밋하지 않은 변경을 두고 새 대화로 떠나려 하면 먼저 묻는다.
  await page.getByRole('button', { name: '새 대화', exact: true }).click();
  const ask = page.getByRole('alertdialog', { name: '커밋하지 않은 변경' });
  await ask.waitFor();
  assert((await ask.textContent()).includes('2개'));
  await ask.getByRole('button', { name: '취소', exact: true }).click();
  assert.equal(await page.locator('.bubble-user').count(), 1, '취소하면 대화가 그대로 남는다');
  // 새로 고쳐도 같은 대화와 작업 폴더로 돌아온다.
  await page.reload();
  await page.locator('.bubble-user').first().waitFor();
  await page.locator('.badge-repo').waitFor();
  assert.equal(await page.getByLabel('기존 저장소 경로').inputValue(), sample);
  assert(await page.getByLabel('기존 저장소 경로').isDisabled(), '돌아온 대화의 저장소는 바꿀 수 없다');
  // 변경을 커밋하지 않은 채 새 대화로 떠나도, 지난 실행 목록에서 다시 열어 커밋할 수 있다.
  await page.getByRole('button', { name: '새 대화', exact: true }).click();
  await ask.getByRole('button', { name: '두고 새 대화 시작', exact: true }).click();
  await page.locator('.bubble-user').waitFor({ state: 'detached' });
  await page.getByRole('button', { name: '지난 실행', exact: true }).click();
  const past = page.getByRole('dialog', { name: '지난 실행' }).locator('.history-list li').first();
  await past.waitFor();
  assert((await past.textContent()).includes('multiply') && (await past.textContent()).includes('커밋 없음') && (await past.textContent()).includes('이어서 가능'));
  await past.getByRole('button', { name: /열기$/ }).click();
  await page.locator('.bubble-user').first().waitFor();
  await page.locator('.badge-repo').waitFor();
  await tab(/^변경/).click();
  await page.locator('.change-list li').first().waitFor();
  const chatFiles = await page.locator('.change-list code').allTextContents();
  assert(chatFiles.includes('src/math.mjs') && chatFiles.includes('test/math.test.mjs'), chatFiles.join(', '));
  assert((await page.locator('.diff').textContent()).includes('multiply'));
  assert((await page.locator('.changes-warn').textContent()).includes('1개'));
  await page.screenshot({ path: '.nexus/repo-chat-changes.png', fullPage: true });
  await page.getByLabel('커밋 메시지').fill('multiply 함수와 테스트 추가');
  await page.getByRole('button', { name: '브랜치에 커밋', exact: true }).click();
  await page.locator('.changes-done').waitFor({ timeout: 30_000 });
  await page.screenshot({ path: '.nexus/repo-chat-committed.png', fullPage: true });
  const [chatBranch] = branches();
  assert(chatBranch, '커밋하면 결과 브랜치가 생긴다');
  assert.equal(git('rev-parse', `${chatBranch}~1`), head);
  assert.equal(git('log', '-1', '--format=%s', chatBranch), 'multiply 함수와 테스트 추가');
  assert(git('show', `${chatBranch}:src/math.mjs`).includes('multiply') && git('show', `${chatBranch}:src/math.mjs`).includes('export function add'));
  assertSourceUntouched();

  // 2) SOP 실행: 같은 저장소에서 계획 승인 → 구현 → 완료 조건 → 커밋.
  await page.getByRole('tab', { name: 'SOP 실행', exact: true }).click();
  await page.getByLabel('SOP 선택').selectOption('repo-fixture');
  await page.getByLabel('SOP AI 엔진 선택').selectOption('claude');
  await page.getByLabel('목표', { exact: true }).fill('Add a subtract(a, b) function to the existing src/math.mjs with tests in the existing test/math.test.mjs. No dependencies.');
  assert.equal(await page.getByLabel('기존 저장소 경로').inputValue(), sample);
  await page.getByRole('button', { name: '실행', exact: true }).click();
  await page.locator('.approval').waitFor({ timeout: 240_000 });
  // 승인을 기다리는 중에 새로 고쳐도 같은 실행으로 돌아와 승인할 수 있다.
  await page.reload();
  await page.locator('.approval').waitFor({ timeout: 30_000 });
  assert.equal(await page.getByLabel('SOP 선택').inputValue(), 'repo-fixture');
  await page.locator('.approval').getByRole('button', { name: '승인', exact: true }).click();
  await page.locator('.run-status.rs-completed').waitFor({ timeout: 300_000 });
  // 커밋하지 않은 변경이 있으면 새로 실행하기 전에 묻고, "변경 보기"로 변경 탭에 간다.
  await page.getByRole('button', { name: '새로 실행', exact: true }).click();
  await page.getByRole('alertdialog', { name: '커밋하지 않은 변경' }).getByRole('button', { name: '변경 보기', exact: true }).click();
  await page.locator('.change-list li').first().waitFor();
  const sopFiles = await page.locator('.change-list code').allTextContents();
  assert(sopFiles.includes('src/math.mjs'), sopFiles.join(', '));
  assert((await page.locator('.diff').textContent()).includes('subtract'));
  await page.screenshot({ path: '.nexus/repo-sop-changes.png', fullPage: true });
  await page.getByRole('button', { name: '브랜치에 커밋', exact: true }).click();
  await page.locator('.changes-done').waitFor({ timeout: 30_000 });
  await tab(/^타임라인/).click();
  await page.locator('.tl-row', { hasText: '커밋' }).last().waitFor();
  await page.screenshot({ path: '.nexus/repo-sop-committed.png', fullPage: true });
  const sopBranch = branches().find((b) => b !== chatBranch);
  assert(sopBranch, 'SOP 실행도 자기 브랜치에 커밋한다');
  assert.equal(git('rev-parse', `${sopBranch}~1`), head);
  assert(git('show', `${sopBranch}:src/math.mjs`).includes('subtract'));
  assert(!git('show', `${sopBranch}:src/math.mjs`).includes('multiply'), '두 실행은 서로의 변경을 보지 않는다');
  assertSourceUntouched();

  // 3) 커밋 전 시크릿 재스캔: 실행한 명령이 만든 파일처럼, 가드레일을 거치지 않고 작업 폴더에 생긴 파일.
  const api = (path, body) => fetch(`http://127.0.0.1:4779${path}`, body === undefined ? undefined : { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  const listRuns = async () => (await (await api('/api/runs')).json()).runs;
  const sopRun = (await listRuns()).find((r) => r.kind === 'sop');
  const chatRun = (await listRuns()).find((r) => r.kind === 'chat');
  const workspaceOf = (run) => join(fixture, 'data', 'runs', run.id, 'workspace');
  await writeFile(join(workspaceOf(sopRun), 'src', 'local-config.mjs'), 'export const region = "kr";\nexport const apiKey = "abcdefgh12345678";\n');
  await tab(/^변경/).click();
  const warning = page.locator('.secret-warning');
  await warning.waitFor();
  assert((await warning.textContent()).includes('1곳') && (await warning.textContent()).includes('src/local-config.mjs:2'));
  assert(!(await warning.textContent()).includes('abcdefgh12345678'), '경고 목록에 값 자체는 싣지 않는다');
  const commitButton = page.getByRole('button', { name: '브랜치에 커밋', exact: true });
  assert(await commitButton.isDisabled(), '확인 표시 전에는 커밋할 수 없다');
  // 화면을 거치지 않고 요청해도 서버가 거절한다.
  const pending = (await (await api(`/api/runs/${sopRun.id}/changes`)).json()).changes;
  assert.deepEqual(pending.secrets, [{ path: 'src/local-config.mjs', line: 2, kind: 'hardcoded_secret' }]);
  const sopTip = git('rev-parse', sopBranch);
  const refusedCommit = await api(`/api/runs/${sopRun.id}/commit`, { message: 'config', tree: pending.tree });
  assert.equal(refusedCommit.status, 409);
  assert((await refusedCommit.json()).error.includes('시크릿으로 보이는 값'));
  assert.equal(git('rev-parse', sopBranch), sopTip, '거절된 커밋은 브랜치를 바꾸지 않는다');
  await page.screenshot({ path: '.nexus/repo-secret-warning.png', fullPage: true });
  await warning.getByRole('checkbox').check();
  await page.getByLabel('커밋 메시지').fill('로컬 설정 추가');
  await commitButton.click();
  await warning.waitFor({ state: 'detached', timeout: 30_000 });
  assert.notEqual(git('rev-parse', sopBranch), sopTip, '확인 표시를 하면 커밋된다');
  assert.equal(git('rev-parse', `${sopBranch}~1`), sopTip);
  await tab(/^타임라인/).click();
  await page.locator('.tl-row', { hasText: '시크릿 경고 1곳을 사람이 확인함' }).waitFor();
  assertSourceUntouched();

  // 4) 지난 실행 삭제: 화면에 열려 있는 실행은 지울 수 없고, 커밋하지 않은 변경이 있으면 한 번 더 묻는다.
  const worktreeCount = () => execFileSync('git', ['-C', sample, 'worktree', 'list'], { encoding: 'utf8' }).trim().split('\n').length;
  assert.equal(worktreeCount(), 3, '원본과 두 실행의 작업 폴더');
  await writeFile(join(workspaceOf(chatRun), 'scratch.txt'), 'not committed\n');
  await page.getByRole('button', { name: '지난 실행', exact: true }).click();
  const historyDialog = page.getByRole('dialog', { name: '지난 실행' });
  const chatRow = historyDialog.locator('.history-list li', { hasText: 'multiply' });
  await chatRow.waitFor();
  assert(await chatRow.getByRole('button', { name: /삭제$/ }).isDisabled(), '대화 모드에 열려 있는 실행은 지울 수 없다');
  assert(await historyDialog.locator('.history-list li', { hasText: 'subtract' }).getByRole('button', { name: /삭제$/ }).isDisabled());
  await page.keyboard.press('Escape');
  await historyDialog.waitFor({ state: 'detached' });
  // 대화 모드에서 새 대화를 시작해 그 실행을 놓는다(커밋하지 않은 변경이 있어 먼저 묻는다).
  await page.getByRole('tab', { name: '대화형 개발', exact: true }).click();
  await page.getByRole('button', { name: '새 대화', exact: true }).click();
  await ask.getByRole('button', { name: '두고 새 대화 시작', exact: true }).click();
  await page.locator('.bubble-user').waitFor({ state: 'detached' });
  await page.getByRole('button', { name: '지난 실행', exact: true }).click();
  await chatRow.waitFor();
  await chatRow.getByRole('button', { name: /삭제$/ }).click();
  const confirmDelete = chatRow.getByRole('alertdialog', { name: '실행 삭제' });
  assert((await confirmDelete.textContent()).includes('되돌릴 수 없습니다') && (await confirmDelete.textContent()).includes(chatBranch));
  await confirmDelete.getByRole('button', { name: '취소', exact: true }).click();
  assert.equal(await chatRow.count(), 1, '취소하면 그대로 남는다');
  await chatRow.getByRole('button', { name: /삭제$/ }).click();
  await confirmDelete.getByRole('button', { name: '지우기', exact: true }).click();
  // 커밋하지 않은 변경이 있어 서버가 지우지 않고 개수를 알려 준다.
  await confirmDelete.getByRole('button', { name: '변경까지 지우기', exact: true }).waitFor();
  assert((await confirmDelete.textContent()).includes('커밋하지 않은 변경이 1개'));
  assert(existsSync(join(fixture, 'data', 'runs', chatRun.id)), '확인받기 전에는 지우지 않는다');
  await page.screenshot({ path: '.nexus/repo-delete-confirm.png', fullPage: true });
  await confirmDelete.getByRole('button', { name: '변경까지 지우기', exact: true }).click();
  await chatRow.waitFor({ state: 'detached', timeout: 30_000 }).catch(async (e) => {
    throw new Error(`삭제되지 않았습니다. 화면의 오류: ${await historyDialog.locator('.msg-bad').allTextContents()}`, { cause: e });
  });
  assert((await historyDialog.locator('[role=status]').textContent()).includes(chatBranch), '결과 브랜치가 남아 있다고 알려 준다');
  assert(!existsSync(join(fixture, 'data', 'runs', chatRun.id)), '기록 폴더가 사라진다');
  assert.equal(worktreeCount(), 2, '그 실행의 worktree 만 사라진다');
  assert(branches().includes(chatBranch) && branches().includes(sopBranch), '결과 브랜치는 지우지 않는다');
  assert(git('show', `${chatBranch}:src/math.mjs`).includes('multiply'));
  assert.equal((await listRuns()).some((r) => r.id === chatRun.id), false);
  assert.equal((await api(`/api/runs/${chatRun.id}/delete`, {})).status, 404, '지운 실행은 더 찾을 수 없다');
  assert.equal((await api('/api/runs/..%2F..%2Fharness/delete', {})).status, 404, '실행 id 가 아닌 값은 경로로 쓰지 않는다');
  assertSourceUntouched();
  assert.deepEqual(errors, []);
  console.log(`PASS: existing repository in chat and SOP (${runtime}); reviewed diff, human commit to ${chatBranch} and ${sopBranch}; a secret-looking value blocks the commit until a human reviews it; a past run is deleted with its worktree while its result branch stays; source branch and working tree untouched; no browser errors.`);
} finally {
  await browser?.close();
  server.kill();
}
