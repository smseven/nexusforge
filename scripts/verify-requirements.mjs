// 요구사항 추적을 실제 AI 엔진으로 확인한다(구독 CLI 사용, 몇 분 걸린다).
// 목표에 ID 를 붙여 적은 인수 조건을 주고, 에이전트가 ID 를 단 테스트를 쓰는지와
// 완료 게이트가 실제 테스트 출력으로 요구사항마다 판정하는지 본다.
// 포트 4786 에 서버를 따로 띄운다. 기본값은 Docker 샌드박스이고, Docker 를 쓸 수 없는 PC 에서만 --host 를 붙인다.
import assert from 'node:assert/strict';
import { cp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { spawn } from 'node:child_process';
import { join, resolve } from 'node:path';
import { serverBinary } from './lib/env.mjs';

const base = 'http://127.0.0.1:4786';
const engine = process.env.NEXUS_ENGINE ?? 'claude';
const host = process.argv.includes('--host');
const fixture = resolve('.nexus/requirements-check');
const data = join(fixture, 'data');
await rm(fixture, { recursive: true, force: true });
await mkdir(data, { recursive: true });
for (const name of ['sops', 'skills', 'templates', 'engines.toml']) await cp(name, join(fixture, name), { recursive: true });
// 요구사항 추적을 완료 조건에 넣은 하네스.
await writeFile(join(fixture, 'harness.toml'), `[sandbox]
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
require_requirements = true
`);
await writeFile(join(fixture, 'sops/requirements-fixture.yaml'), `id: requirements-fixture
name: Requirement tracking fixture
description: Real AI implementation judged per requirement at the exit gate
roles:
  - { id: builder, name: Builder, title: Implement and test, kind: agent }
  - { id: harness, name: Harness, title: Verify, kind: harness }
steps:
  - id: build
    role: builder
    title: Implement and test
    goal: Implement the requirements in src/ as ES modules and write tests under test/ that run with node --test. Run the tests and report the actual result. Do not use packages.
    verify: harness
  - { id: exit, role: harness, title: Final check, gate: exit }
`);

const goal = `할인 계산 모듈 (src/discount.mjs)

## PRD
### 인수 조건
- AC-1: applyDiscount(price, percent) 는 percent 만큼 할인한 값을 원 단위로 내림해 돌려준다. 예: (10000, 15) → 8500
- AC-2: percent 가 0 보다 작거나 100 보다 크면 RangeError 를 던진다.
- AC-3: price 가 정수가 아니면 TypeError 를 던진다.
`;

const env = { ...process.env, NEXUS_ROOT: fixture, NEXUS_DATA: data, NEXUS_STUDIO: resolve('studio/out'), PORT: '4786', NEXUS_PACE_MS: '0' };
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
  assert.equal(boot.harness.exit_criteria.require_requirements, true);
  const sandbox = (await api('/api/sandbox/status', {})).json;
  assert(sandbox.ready, `샌드박스를 쓸 수 없습니다: ${sandbox.detail}${host ? '' : ' (Docker 를 쓸 수 없는 PC 에서는 --host)'}`);

  const started = await api('/api/runs', { sopId: 'requirements-fixture', goal, engine });
  assert.equal(started.status, 200, JSON.stringify(started.json));
  const id = started.json.runId;
  const until = Date.now() + 10 * 60_000;
  let log = [];
  for (;;) {
    log = await events(id);
    if (log.some((e) => e.type === 'run.completed' || e.type === 'run.failed')) break;
    assert(Date.now() < until, `10분 안에 끝나지 않았습니다 (마지막 이벤트 ${log.at(-1)?.type})`);
    await new Promise((r) => setTimeout(r, 1000));
  }

  const checked = log.find((e) => e.type === 'requirements.checked');
  assert(checked, '완료 게이트에서 요구사항을 판정해야 한다');
  assert.equal(checked.required, true);
  assert.deepEqual(checked.items.map((i) => i.id), ['AC-1', 'AC-2', 'AC-3']);
  const exit = log.find((e) => e.type === 'exit.checked');
  const failure = log.find((e) => e.type === 'run.failed');
  assert(!failure, `실행이 실패했습니다: ${failure?.reason}\n요구사항: ${JSON.stringify(checked.items)}\n완료 조건: ${JSON.stringify(exit?.items)}`);
  // 실제 node --test 출력에서 ID 를 단 테스트의 통과를 읽었다.
  for (const item of checked.items) {
    assert.equal(item.status, 'verified', `${item.id}: ${JSON.stringify(item)}`);
    assert(item.tests.length > 0 && item.tests.every((path) => path.startsWith('test/')), JSON.stringify(item));
    const source = await readFile(join(data, 'runs', id, 'workspace', item.tests[0]), 'utf8');
    assert(source.includes(item.id), `${item.tests[0]} 에 ${item.id} 가 있어야 한다`);
  }
  assert.equal(exit.met, true);
  const gate = exit.items.find((i) => i.label.includes('요구사항'));
  assert(gate?.ok && gate.label === '요구사항 3개 모두 테스트로 검증', JSON.stringify(exit.items));
  // 구현도 실제로 요구사항대로 동작한다(판정과 별개로 직접 확인).
  const module = await import(`file://${join(data, 'runs', id, 'workspace', 'src', 'discount.mjs').replaceAll('\\', '/')}`);
  assert.equal(module.applyDiscount(10000, 15), 8500);
  assert.throws(() => module.applyDiscount(10000, 101), RangeError);
  assert.throws(() => module.applyDiscount(10.5, 10), TypeError);

  await writeFile(resolve('.nexus/requirements-verification.json'), JSON.stringify({ passed: true, engine, runtime: host ? 'host' : 'docker', run: id, items: checked.items, at: new Date().toISOString() }, null, 2));
  console.log(`PASS: requirement tracking (${engine}, ${host ? 'host' : 'docker'}); the agent named AC-1..AC-3 in its tests and the exit gate verified each one from the real test output.`);
} finally {
  server.kill();
}
