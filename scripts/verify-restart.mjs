// 서버를 껐다 켠 뒤에도 실행이 이어지는지 실제 AI 엔진으로 확인한다(구독 CLI 사용, 몇 분 걸린다).
// 포트 4784 에 서버를 따로 띄운다. 프로젝트의 harness.toml 은 바꾸지 않고, 검증용 하네스를 요청에 실어 보낸다.
// 기본값은 Docker 샌드박스이고, Docker 를 쓸 수 없는 PC 에서만 --host 를 붙인다.
import assert from 'node:assert/strict';
import { mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { spawn } from 'node:child_process';
import { join, resolve } from 'node:path';
import { serverBinary } from './lib/env.mjs';

const base = 'http://127.0.0.1:4784';
const engine = process.env.NEXUS_ENGINE ?? 'claude';
const host = process.argv.includes('--host');
const data = resolve('.nexus/restart-check/data');
await rm(resolve('.nexus/restart-check'), { recursive: true, force: true });
await mkdir(data, { recursive: true });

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
[hooks]
pre_exit = ["node --test"]
[exit_criteria]
require_hooks_pass = true
max_self_heal_retries = 3
`;

/** 서버를 띄우고 응답할 때까지 기다린다. 다시 띄워도 같은 데이터 폴더를 쓴다. */
async function startServer() {
  const env = { ...process.env, NEXUS_DATA: data, NEXUS_STUDIO: resolve('studio/out'), PORT: '4784', NEXUS_PACE_MS: '0' };
  // Claude Code 안에서 돌려도 claude 엔진이 중첩 실행으로 거절되지 않게 한다.
  delete env.CLAUDECODE;
  const child = spawn(serverBinary(), [], { windowsHide: true, env, stdio: ['ignore', 'ignore', 'inherit'] });
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${base}/api/bootstrap`)).ok) return child; } catch {}
    await new Promise((done) => setTimeout(done, 100));
  }
  child.kill();
  throw new Error('서버가 응답하지 않습니다');
}
async function stopServer(child) {
  const exited = new Promise((done) => child.once('exit', done));
  child.kill();
  await exited;
}
async function api(path, body) {
  const res = await fetch(base + path, body === undefined ? undefined : { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  const json = await res.json().catch(() => ({}));
  return { status: res.status, json };
}
/** 실행의 감사 로그. 서버가 꺼져 있어도 읽을 수 있다. */
async function events(id) {
  const text = await readFile(join(data, 'runs', id, 'audit.jsonl'), 'utf8').catch(() => '');
  return text.split('\n').filter(Boolean).map((line) => JSON.parse(line));
}
async function waitFor(id, what, done, minutes = 8) {
  const until = Date.now() + minutes * 60_000;
  for (;;) {
    const list = await events(id);
    if (done(list)) return list;
    const failed = list.find((e) => e.type === 'run.failed');
    if (failed) throw new Error(`${what}: 실행이 실패했습니다: ${failed.reason}`);
    if (Date.now() > until) throw new Error(`${what}: ${minutes}분 안에 끝나지 않았습니다 (마지막 이벤트 ${list.at(-1)?.type})`);
    await new Promise((r) => setTimeout(r, 1000));
  }
}
const count = (list, type) => list.filter((e) => e.type === type).length;
const listed = async (id) => (await api('/api/runs')).json.runs.find((r) => r.id === id);

let server = await startServer();
try {
  const boot = (await api('/api/bootstrap')).json;
  assert(boot.engines.find((e) => e.id === engine)?.available, `'${engine}' CLI 가 필요합니다`);
  const sandbox = (await api('/api/sandbox/status', { harnessToml })).json;
  assert(sandbox.ready, `샌드박스를 쓸 수 없습니다: ${sandbox.detail}${host ? '' : ' (Docker 를 쓸 수 없는 PC 에서는 --host)'}`);

  // 1. 대화: 지시 하나를 끝낸 뒤 서버를 껐다 켜고, 앞선 지시를 가리키는 지시를 이어서 보낸다.
  const chat = await api('/api/chat', { engine, harnessToml, brief: '파일 이름은 모두 소문자로 쓴다.' });
  assert.equal(chat.status, 200, JSON.stringify(chat.json));
  const chatId = chat.json.sessionId;
  const config = (await api(`/api/runs/${chatId}/config`)).json;
  assert.match(config.hash, /^[0-9a-f]{12}$/);
  assert.equal(config.engine, engine);
  assert.equal((await api(`/api/chat/${chatId}/messages`, { text: 'restart-note.txt 파일을 만들고 첫 줄에 alpha 라고만 써 줘.' })).status, 200);
  await waitFor(chatId, '첫 지시', (list) => list.some((e) => e.type === 'step.completed' && e.stepId === 't1'));
  const note = join(data, 'runs', chatId, 'workspace', 'restart-note.txt');
  assert.match(await readFile(note, 'utf8'), /^alpha\s*$/);

  await stopServer(server);
  server = await startServer();
  let row = await listed(chatId);
  assert.equal(row.live, true, '서버를 다시 시작해도 대화를 이어서 쓸 수 있다');
  assert.deepEqual((await api(`/api/runs/${chatId}/config`)).json, config, '다시 시작한 뒤에도 같은 설정이다');
  // 파일 이름을 말하지 않는다. 되살린 대화 기록에서 알아야 한다.
  assert.equal((await api(`/api/chat/${chatId}/messages`, { text: '방금 만든 그 파일의 둘째 줄에 beta 를 추가해 줘. 파일 이름은 다시 말하지 않을게.' })).status, 200);
  const chatLog = await waitFor(chatId, '다시 시작한 뒤의 지시', (list) => list.some((e) => e.type === 'step.completed' && e.stepId === 't2'));
  assert.equal(count(chatLog, 'turn.failed'), 0, JSON.stringify(chatLog.find((e) => e.type === 'turn.failed')));
  assert.match(await readFile(note, 'utf8'), /^alpha\r?\nbeta\s*$/, '앞선 지시의 파일을 이어서 고친다');
  console.log('대화: 서버를 다시 시작한 뒤 앞선 지시를 이어서 처리했습니다.');

  // 2. SOP: 승인을 기다리던 중에 서버를 껐다 켠다. 멈춤으로 열리고, 재개하면 승인을 다시 요청한 뒤 다음 단계의 엔진을 부른다.
  const started = await api('/api/runs', { sopId: 'fullstack-feature', goal: '문자열을 URL 슬러그로 바꾸는 slugify 함수를 src/slug.mjs 에 추가한다. 테스트는 node --test 로 돈다.', harnessToml, engine });
  assert.equal(started.status, 200, JSON.stringify(started.json));
  const runId = started.json.runId;
  const pinned = (await api(`/api/runs/${runId}/config`)).json;
  await waitFor(runId, '승인 요청', (list) => count(list, 'approval.requested') === 1);
  await stopServer(server);
  const atShutdown = await events(runId);
  await new Promise((r) => setTimeout(r, 1500)); // 꺼져 있던 시간
  server = await startServer();
  row = await listed(runId);
  assert.equal(row.live, true);
  assert.equal(row.status, 'stopped', '끝나지 못한 실행은 멈춤으로 나온다');
  assert.equal((await api(`/api/runs/${runId}/approval`, { stepId: atShutdown.findLast((e) => e.type === 'approval.requested').stepId, approved: true })).status, 409, '꺼지기 전의 승인 요청에는 답할 수 없다');
  let log = await events(runId);
  assert.equal(log.at(-1).type, 'run.stopped');
  assert.equal(log.at(-1).ts, atShutdown.at(-1).ts, '꺼져 있던 시간은 실행 시간에 들어가지 않는다');
  assert.deepEqual((await api(`/api/runs/${runId}/config`)).json, pinned);

  assert.equal((await api(`/api/runs/${runId}/resume`, {})).status, 200);
  log = await waitFor(runId, '재개 후 승인 요청', (list) => count(list, 'approval.requested') === 2);
  const gate = log.findLast((e) => e.type === 'approval.requested');
  assert.equal((await api(`/api/runs/${runId}/approval`, { stepId: gate.stepId, approved: true })).status, 200);
  // 승인 다음 단계에서 되살린 엔진이 실제로 불려 답을 낸다.
  const resumedAt = log.findIndex((e) => e.type === 'run.resumed');
  log = await waitFor(runId, '재개 후 엔진 호출', (list) => list.slice(resumedAt).some((e) => e.type === 'engine.call' && e.ok));
  const provider = log.find((e) => e.type === 'run.started').provider;
  assert(log.slice(resumedAt).find((e) => e.type === 'engine.call').engine.length > 0 && provider !== 'simulated');
  // 끝까지 돌리지 않고 멈춘다(SOP 전체 검증은 verify-live 가 한다).
  await api(`/api/runs/${runId}/stop`, {});
  await waitFor(runId, '중단', (list) => list.at(-1).type === 'run.stopped' || list.at(-1).type === 'run.completed', 3);
  console.log('SOP: 서버를 다시 시작한 뒤 멈춤으로 열렸고, 재개하자 승인을 다시 요청한 뒤 엔진을 불렀습니다.');

  await writeFile(resolve('.nexus/restart-verification.json'), JSON.stringify({ passed: true, engine, runtime: host ? 'host' : 'docker', chat: chatId, run: runId, at: new Date().toISOString() }, null, 2));
  console.log(`PASS: restart (${engine}, ${host ? 'host' : 'docker'}); a chat takes the next instruction with its earlier context after a server restart, an SOP run reopens as stopped with the same pinned settings and resumes through a fresh approval into a real engine call.`);
} finally {
  server.kill();
}
