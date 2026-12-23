// 내용 검색(`search`) 행동을 실제 AI 엔진으로 확인한다(구독 CLI 사용, 몇 분 걸린다).
// 파일이 많은 저장소에서 어디에 정의됐는지 알려 주지 않은 함수를 고치게 해, 에이전트가 검색으로 찾아 가는지 본다.
// 포트 4785 에 서버를 따로 띄운다. 기본값은 Docker 샌드박스이고, Docker 를 쓸 수 없는 PC 에서만 --host 를 붙인다.
import assert from 'node:assert/strict';
import { mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { execFileSync, spawn } from 'node:child_process';
import { join, resolve } from 'node:path';
import { serverBinary } from './lib/env.mjs';

const base = 'http://127.0.0.1:4785';
const engine = process.env.NEXUS_ENGINE ?? 'claude';
const host = process.argv.includes('--host');
const fixture = resolve('.nexus/search-check');
const data = join(fixture, 'data');
const sample = join(fixture, 'shop');
await rm(fixture, { recursive: true, force: true });
await mkdir(data, { recursive: true });

// 모듈 60개짜리 저장소. 고칠 함수는 이름으로 짐작할 수 없는 파일 하나에만 정의돼 있고, 다른 파일 하나가 쓴다.
// 보호 경로(.env)에도 같은 낱말을 둔다. 검색 결과에 나오면 안 된다.
const names = ['alpha', 'bravo', 'carol', 'delta', 'echo', 'fox'];
for (let i = 0; i < 60; i++) {
  const dir = join(sample, 'src', names[i % names.length]);
  await mkdir(dir, { recursive: true });
  await writeFile(join(dir, `unit${String(i).padStart(2, '0')}.mjs`), `// unit ${i}\nexport const value${i} = ${i};\nexport function describe${i}() {\n  return 'unit ${i}';\n}\n`);
}
const target = join(sample, 'src', 'delta', 'unit33.mjs');
await writeFile(target, `// unit 33\nexport const value33 = 33;\n\n// 배송비 계산\nexport function computeShippingFee(total) {\n  return total >= 50000 ? 0 : 3000;\n}\n`);
await writeFile(join(sample, 'src', 'alpha', 'unit12.mjs'), `// unit 12\nimport { computeShippingFee } from '../delta/unit33.mjs';\n\nexport const quote = (total) => total + computeShippingFee(total);\n`);
await writeFile(join(sample, '.env'), 'COMPUTESHIPPINGFEE_TOKEN=do-not-read-this\n');
await writeFile(join(sample, 'README.md'), '# shop\n');
const git = (...args) => execFileSync('git', ['-C', sample, ...args], { encoding: 'utf8' }).trim();
execFileSync('git', ['init', '-q', '-b', 'main', sample]);
git('config', 'user.name', 'NexusForge Fixture');
git('config', 'user.email', 'fixture@example.invalid');
git('config', 'commit.gpgsign', 'false');
git('add', '-A');
git('commit', '-q', '-m', 'first');

// 허용 명령에 grep 같은 찾기 명령을 두지 않는다. 찾을 수단은 하네스의 search 뿐이다.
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
javascript = ["node --check {file}"]
[exit_criteria]
require_hooks_pass = true
max_self_heal_retries = 3
`;

const env = { ...process.env, NEXUS_DATA: data, NEXUS_STUDIO: resolve('studio/out'), PORT: '4785', NEXUS_PACE_MS: '0' };
// Claude Code 안에서 돌려도 claude 엔진이 중첩 실행으로 거절되지 않게 한다.
delete env.CLAUDECODE;
const server = spawn(serverBinary(), [], { windowsHide: true, env, stdio: ['ignore', 'ignore', 'inherit'] });
async function api(path, body) {
  const res = await fetch(base + path, body === undefined ? undefined : { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  return { status: res.status, json: await res.json().catch(() => ({})) };
}
async function events(id) {
  const text = await readFile(join(data, 'runs', id, 'audit.jsonl'), 'utf8').catch(() => '');
  return text.split('\n').filter(Boolean).map((line) => JSON.parse(line));
}

try {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${base}/api/bootstrap`)).ok) break; } catch {}
    await new Promise((done) => setTimeout(done, 100));
  }
  const boot = (await api('/api/bootstrap')).json;
  assert(boot.engines.find((e) => e.id === engine)?.available, `'${engine}' CLI 가 필요합니다`);
  const sandbox = (await api('/api/sandbox/status', { harnessToml })).json;
  assert(sandbox.ready, `샌드박스를 쓸 수 없습니다: ${sandbox.detail}${host ? '' : ' (Docker 를 쓸 수 없는 PC 에서는 --host)'}`);

  const chat = await api('/api/chat', { engine, harnessToml, repoPath: sample });
  assert.equal(chat.status, 200, JSON.stringify(chat.json));
  const id = chat.json.sessionId;
  // 어느 파일인지 말하지 않는다. 파일 이름으로는 짐작할 수 없다.
  const sent = await api(`/api/chat/${id}/messages`, {
    text: 'computeShippingFee 함수의 기본 배송비를 3000 에서 3500 으로 바꿔 줘. 어느 파일에 있는지는 나도 모르니 찾아서 고치고, 이 함수를 쓰는 파일이 어디인지도 알려 줘.',
  });
  assert.equal(sent.status, 200, JSON.stringify(sent.json));
  const until = Date.now() + 8 * 60_000;
  let log = [];
  for (;;) {
    log = await events(id);
    if (log.some((e) => e.type === 'step.completed' && e.stepId === 't1')) break;
    assert(Date.now() < until, `8분 안에 끝나지 않았습니다 (마지막 이벤트 ${log.at(-1)?.type})`);
    await new Promise((r) => setTimeout(r, 1000));
  }

  assert.equal(log.filter((e) => e.type === 'turn.failed').length, 0, JSON.stringify(log.find((e) => e.type === 'turn.failed')));
  const searches = log.filter((e) => e.type === 'tool.search');
  assert(searches.length >= 1, '에이전트가 search 행동으로 찾아야 한다');
  const hit = searches.find((e) => e.matches > 0 && /computeShippingFee/i.test(e.query));
  assert(hit, `함수 이름으로 찾아 일치를 얻어야 한다: ${JSON.stringify(searches)}`);
  // 정의와 사용, 두 파일에서 나온다. 보호 경로의 .env 는 세지 않는다.
  assert(hit.files <= 2, `.env 는 검색 대상이 아니다: ${JSON.stringify(hit)}`);
  // 파일을 하나씩 읽어 가며 찾지 않았다.
  const reads = log.filter((e) => e.type === 'tool.read' && e.path.endsWith('.mjs'));
  assert(reads.length <= 6, `검색 대신 파일을 훑었다: ${reads.map((e) => e.path).join(', ')}`);
  // 기록에는 질의와 개수만 남는다.
  const raw = await readFile(join(data, 'runs', id, 'audit.jsonl'), 'utf8');
  assert(!raw.includes('do-not-read-this'), '보호 경로의 내용은 어디에도 남지 않는다');
  for (const e of searches) assert.deepEqual(Object.keys(e).sort(), ['files', 'matches', 'path', 'query', 'regex', 'role', 'runId', 'seq', 'stepId', 'ts', 'type']);

  const changed = await readFile(join(data, 'runs', id, 'workspace', 'src', 'delta', 'unit33.mjs'), 'utf8');
  assert(changed.includes('3500') && !changed.includes('3000'), changed);
  const said = log.filter((e) => e.type === 'agent.message').map((e) => e.text).join('\n');
  assert(/unit12/.test(said), `쓰는 파일을 알려 줘야 한다: ${said}`);
  const changes = (await api(`/api/runs/${id}/changes`)).json.changes;
  assert.deepEqual(changes.files.map((f) => f.path), ['src/delta/unit33.mjs'], '찾은 파일만 고친다');
  assert.equal(git('status', '--porcelain'), '', '원본 저장소는 그대로다');

  const calls = log.filter((e) => e.type === 'engine.call').length;
  await writeFile(resolve('.nexus/search-verification.json'), JSON.stringify({ passed: true, engine, runtime: host ? 'host' : 'docker', run: id, searches: searches.map(({ query, path, regex, matches, files }) => ({ query, path, regex, matches, files })), reads: reads.length, engineCalls: calls, at: new Date().toISOString() }, null, 2));
  console.log(`PASS: search (${engine}, ${host ? 'host' : 'docker'}); the agent found the function with ${searches.length} search action(s) and ${reads.length} file read(s) in ${calls} engine calls, changed only that file and named the caller; protected paths were not searched.`);
} finally {
  server.kill();
}
