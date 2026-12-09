// Real browser + subscribed CLI acceptance test for the reference document folder.
// A folder holds an "always" rule, a Word document and a Hangul document. The agent must follow the always rule
// without being told, and read the on-demand documents with the "reference" action to answer.
// Host execution requires --host.
// Install browser test tooling separately: npm install --prefix .nexus/browser-check --no-save playwright
import assert from 'node:assert/strict';
import { cp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { execFileSync, spawn } from 'node:child_process';
import { resolve, delimiter, join } from 'node:path';
import { homedir } from 'node:os';
import { chromium } from '../.nexus/browser-check/node_modules/playwright/index.mjs';

const fixture = resolve('.nexus/reference-fixture');
// 한글과 공백이 든 경로
const docs = join(fixture, '참조 문서');
const samples = resolve('crates/nexus-core/tests/fixtures/reference');
const runtime = process.argv.includes('--host') ? 'host' : 'docker';
const base = 'http://127.0.0.1:4783';
const RULE = '이 프로젝트의 모든 함수 이름은 접두사 nf_ 로 시작한다.';
const CODENAME = '파란고래-7341';

await rm(fixture, { recursive: true, force: true });
await mkdir(join(docs, '항상'), { recursive: true });
await mkdir(join(docs, '기능'), { recursive: true });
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
[exit_criteria]
require_hooks_pass = true
max_self_heal_retries = 3
`);
await writeFile(join(docs, '항상', '핵심 규칙.md'), `# 핵심 규칙\n${RULE}\n`);
await cp(join(samples, 'spec.docx'), join(docs, '기능', '환불.docx'));
await cp(join(samples, 'spec.hwp'), join(docs, '기능', '정산.hwp'));
await writeFile(join(docs, '백업.zip'), Buffer.from([0x50, 0x4b, 3, 4, 0, 0, 0xff, 0xfe, 0, 1]));

// 저장소 안의 docs 폴더를 참조 문서로도 고르는 경우
const repo = join(fixture, 'sample-repo');
await mkdir(join(repo, 'docs'), { recursive: true });
await writeFile(join(repo, 'docs', 'guide.md'), '# guide\nUse tabs.\n');
await writeFile(join(repo, 'index.mjs'), 'export const one = 1;\n');
const git = (...args) => execFileSync('git', ['-C', repo, ...args], { stdio: 'ignore' });
execFileSync('git', ['init', '-q', '-b', 'main', repo], { stdio: 'ignore' });
git('config', 'user.name', 'NexusForge Fixture');
git('config', 'user.email', 'fixture@example.invalid');
git('config', 'commit.gpgsign', 'false');
git('add', '-A');
git('commit', '-q', '-m', 'first');

const data = join(fixture, 'data');
const serverEnv = { ...process.env, PATH: join(homedir(), '.local', 'bin') + delimiter + process.env.PATH,
  NEXUS_ROOT: fixture, NEXUS_DATA: data, NEXUS_STUDIO: resolve('studio/out'), PORT: '4783', NEXUS_PACE_MS: '0' };
delete serverEnv.CLAUDECODE;
const server = spawn(resolve('target/debug/nexusforge.exe'), [], { windowsHide: true, env: serverEnv, stdio: ['ignore', 'pipe', 'pipe'] });
server.stdout.on('data', (chunk) => process.stdout.write(chunk));
server.stderr.on('data', (chunk) => process.stderr.write(chunk));

const post = async (path, body) => {
  const res = await fetch(base + path, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  return { status: res.status, body: await res.json().catch(() => ({})) };
};
/** 실행의 감사 로그(이벤트 한 줄씩) */
const audit = async (runId) => (await readFile(join(data, 'runs', runId, 'audit.jsonl'), 'utf8')).split('\n').filter(Boolean).map((line) => JSON.parse(line));
const until = async (what, check, timeout = 300_000) => {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    const value = await check();
    if (value) return value;
    await new Promise((done) => setTimeout(done, 500));
  }
  throw new Error(`시간 초과: ${what}`);
};
/** 참조 문서의 내용이 참조 이벤트에 실리지 않았는지 */
const noContentInReferenceEvents = (events) => {
  const lines = events.filter((e) => e.type.startsWith('reference.')).map((e) => JSON.stringify(e)).join('\n');
  assert(!lines.includes('nf_') && !lines.includes(CODENAME), `참조 이벤트에 문서 내용이 실렸다: ${lines}`);
};

let browser;
const skipped = [];
try {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${base}/api/bootstrap`)).ok) break; } catch {}
    await new Promise((done) => setTimeout(done, 100));
  }
  const boot = await (await fetch(`${base}/api/bootstrap`)).json();
  const sandbox = (await post('/api/sandbox/status', {})).body;
  assert(sandbox.ready, sandbox.detail);

  browser = await chromium.launch({ headless: true, executablePath: 'C:/Program Files/Google/Chrome/Application/chrome.exe' });
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(base);
  await page.getByRole('tab', { name: '대화형 개발', exact: true }).click();
  await page.getByLabel('AI 엔진 선택', { exact: true }).selectOption('claude');

  // 1) 화면: 폴더를 적으면 시작하기 전에 몇 개를 어떻게 참조하는지, 무엇이 제외되는지 알려 준다.
  await page.getByLabel('참조 문서 폴더', { exact: true }).fill(docs);
  await page.locator('.badge-reference', { hasText: /항상 참조 1개\(\d+자\) · 필요 시 참조 2개 · 제외 1개/ }).waitFor();
  await page.locator('.reference-skipped summary').click();
  const excluded = await page.locator('.reference-skipped li').first().textContent();
  assert(excluded.includes('백업.zip') && excluded.includes('읽을 수 없는 형식'), excluded);
  await page.locator('.reference-skipped summary').click();
  await page.screenshot({ path: '.nexus/reference-field.png', fullPage: true });

  // 2) 항상 참조: 지시에서 말하지 않아도 규칙을 따른다.
  const send = async (text) => {
    await page.getByLabel('지시 입력').fill(text);
    await page.getByRole('button', { name: '보내기', exact: true }).click();
    await page.getByRole('button', { name: '중단', exact: true }).waitFor();
    await page.getByRole('button', { name: '보내기', exact: true }).waitFor({ timeout: 300_000 });
    assert.equal(await page.locator('.bubble-error').count(), 0);
  };
  await send('Create src/math.mjs that exports one function adding two numbers. Do not write tests.');
  const session = JSON.parse(await page.evaluate(() => sessionStorage.getItem('nexusforge.session')));
  const chatId = session.chat.id;
  const { files } = await (await fetch(`${base}/api/runs/${chatId}/files`)).json();
  const source = await (await fetch(`${base}/api/runs/${chatId}/file?path=src/math.mjs`)).json();
  const code = source.content ?? JSON.stringify(source);
  assert(/export\s+(const|function)\s+nf_/.test(code), `항상 참조의 이름 규칙을 따라야 한다: ${code}`);
  // 참조 문서는 작업 폴더에 들어가지 않는다.
  assert(!files.some((f) => /핵심 규칙|환불|정산/.test(f.path)), JSON.stringify(files));

  // 3) 필요 시 참조: Word 문서를 reference 동작으로 읽고 답한다.
  await send('Without creating or running anything: what is the codename of the refund approval step? It is written in one of the reference documents. Answer with the codename.');
  assert((await page.locator('.bubble-agent').last().textContent()).includes(CODENAME), 'Word 문서에서 코드명을 찾아 답해야 한다');
  let events = await audit(chatId);
  const attached = events.find((e) => e.type === 'reference.attached');
  assert.deepEqual(attached.always, ['항상/핵심 규칙.md']);
  assert.deepEqual([attached.onDemand, attached.skipped], [2, [{ path: '백업.zip', reason: 'format' }]]);
  const read = events.filter((e) => e.type === 'reference.read').map((e) => e.path);
  assert(read.includes('기능/환불.docx') || read.includes('기능/정산.hwp'), `reference 동작으로 문서를 읽어야 한다: ${read}`);
  noContentInReferenceEvents(events);
  // 타임라인에 연결과 읽기가 보인다.
  await page.getByRole('tab', { name: /타임라인/ }).first().click().catch(() => {});
  await page.screenshot({ path: '.nexus/reference-answered.png', fullPage: true });
  assert.deepEqual(errors, []);

  // 4) 이미지·PDF 를 받지 못하는 엔진(Codex)도 한글 문서는 글로 바뀌어 읽힌다.
  const codex = boot.engines.find((e) => e.id === 'codex');
  if (codex?.available) {
    const started = await post('/api/chat', { engine: 'codex', referencePath: docs });
    assert.equal(started.status, 200, JSON.stringify(started.body));
    const id = started.body.sessionId;
    const sent = await post(`/api/chat/${id}/messages`, {
      text: 'Without creating or running anything: read the reference document 기능/정산.hwp with the reference action and tell me the codename written in it.',
    });
    assert.equal(sent.status, 200, JSON.stringify(sent.body));
    events = await until('codex 답', async () => {
      const list = await audit(id);
      return list.some((e) => e.type === 'step.completed') && list;
    });
    if (events.every((e) => e.type !== 'engine.call' || !e.ok)) {
      // Codex CLI 자체가 답하지 못했다(로그인, 계정이 쓸 수 없는 모델 등). 참조 문서와 무관하므로 건너뛴 것으로 보고한다.
      const reason = events.find((e) => e.type === 'turn.failed')?.reason ?? '';
      skipped.push('codex');
      console.log(`SKIPPED codex: 엔진 호출이 실패했습니다. ${reason.split(/\r?\n/).pop()}`);
    } else {
      assert(events.some((e) => e.type === 'reference.read' && e.path === '기능/정산.hwp'), 'Codex 도 한글 문서를 읽는다');
      const said = events.filter((e) => e.type === 'agent.message').map((e) => e.text).join(' ');
      assert(said.includes(CODENAME), `한글 문서의 코드명을 답해야 한다: ${said}`);
      noContentInReferenceEvents(events);
    }
  } else {
    skipped.push('codex');
    console.log('SKIPPED codex: CLI 가 설치돼 있지 않습니다');
  }

  // 5) SOP: AI 엔진으로 실행하면 참조 문서가 연결되고 첫 단계부터 프롬프트에 실린다. 시뮬레이션은 연결하지 않는다.
  const simulated = await post('/api/runs', { sopId: 'fullstack-feature', goal: '슬러그 함수', referencePath: docs });
  assert.equal(simulated.status, 200);
  await new Promise((done) => setTimeout(done, 1000));
  assert(!(await audit(simulated.body.runId)).some((e) => e.type === 'reference.attached'), '시뮬레이션은 참조 문서를 연결하지 않는다');
  await post(`/api/runs/${simulated.body.runId}/stop`, {});
  const sop = await post('/api/runs', { sopId: 'fullstack-feature', goal: 'Add a slugify function in src/slug.mjs', engine: 'claude', referencePath: docs });
  assert.equal(sop.status, 200, JSON.stringify(sop.body));
  events = await until('SOP 첫 엔진 호출', async () => {
    const list = await audit(sop.body.runId);
    return list.some((e) => e.type === 'engine.call') && list;
  });
  assert(events.some((e) => e.type === 'reference.attached' && e.always.length === 1), 'SOP 실행에도 참조 문서가 연결된다');
  assert(events.find((e) => e.type === 'engine.call').ok, 'SOP 의 첫 엔진 호출이 성공한다');
  // 끝까지 돌리지 않고 멈춘다(SOP 전체 검증은 verify-live 가 한다).
  await post(`/api/runs/${sop.body.runId}/stop`, {});

  // 6) 저장소와 그 안의 docs 를 함께 고른다: 참조는 원본 폴더에서 읽고, 변경 목록에는 아무것도 생기지 않는다.
  const both = await post('/api/chat', { engine: 'claude', repoPath: repo, referencePath: join(repo, 'docs') });
  assert.equal(both.status, 200, JSON.stringify(both.body));
  const linked = (await audit(both.body.sessionId)).find((e) => e.type === 'reference.attached');
  assert.equal(linked.onDemand, 1);
  const changes = await (await fetch(`${base}/api/runs/${both.body.sessionId}/changes`)).json();
  assert.equal(changes.changes.files.length, 0, JSON.stringify(changes));

  // 없는 폴더로는 대화를 시작할 수 없고, 실행도 생기지 않는다.
  const missing = await post('/api/chat', { engine: 'claude', referencePath: join(docs, '없음') });
  assert.equal(missing.status, 400);
  assert(missing.body.error.includes('참조 문서 폴더를 찾을 수 없습니다'));

  console.log(`PASS: reference documents (${runtime}); folder checked before start, always rule followed without being told, Word document read on demand${skipped.includes('codex') ? '' : ', Hangul document read by a text-only engine'}, AI SOP run linked and simulated run not, repository + its docs folder leave no changes, no content in reference events, no browser errors.${skipped.length ? ` SKIPPED: ${skipped.join(', ')}` : ''}`);
} finally {
  await browser?.close();
  server.kill();
}
