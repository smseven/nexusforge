// 리뷰 게이트·읽기 전용 역할·단계 빼기·조건부 단계·저장소 지침을 실제 AI 엔진으로 확인한다(구독 CLI 사용, 몇 분 걸린다).
// 작은 git 저장소(AGENTS.md 에 이름 규칙)를 연결해 분석(읽기 전용) → 구현 → 리뷰 게이트 → 완료 조건 → 커밋 메시지 초안(읽기 전용)
// SOP 를 돌린다. 사람이 뺀 단계와 조건에 맞지 않는 단계는 건너뛰어야 하고, 읽기 전용 역할은 파일을 바꾸거나 명령을
// 실행하지 못해야 하며, 구현은 지시에서 말하지 않은 저장소 지침의 이름 규칙을 따라야 한다.
// 포트 4787 에 서버를 따로 띄운다. 기본값은 Docker 샌드박스이고, Docker 를 쓸 수 없는 PC 에서만 --host 를 붙인다.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { cp, mkdir, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { serverBinary } from './lib/env.mjs';

const base = 'http://127.0.0.1:4787';
const engine = process.env.NEXUS_ENGINE ?? 'claude';
const host = process.argv.includes('--host');
const fixture = resolve('.nexus/review-check');
const data = join(fixture, 'data');
const repo = join(fixture, 'repo');
await rm(fixture, { recursive: true, force: true });
await mkdir(data, { recursive: true });
for (const name of ['sops', 'skills', 'templates', 'engines.toml']) await cp(name, join(fixture, name), { recursive: true });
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
await writeFile(join(fixture, 'sops/review-fixture.yaml'), `id: review-fixture
name: Review gate fixture
description: Read-only analysis, implementation, review gate, exit gate and a read-only commit note
roles:
  - { id: analyst, name: Analyst, title: Spec, kind: agent, access: read }
  - { id: builder, name: Builder, title: Implement and test, kind: agent }
  - { id: reviewer, name: Reviewer, title: Review, kind: agent, access: read }
  - { id: writer, name: Writer, title: Commit note, kind: agent, access: read }
  - { id: harness, name: Harness, title: Verify, kind: harness }
steps:
  - id: analyze
    role: analyst
    title: Write the work spec
    goal: Read the repository and state the work spec (files to add, tests per requirement ID) with say. Do not change files.
  - id: build
    role: builder
    title: Implement and test
    goal: Implement the requirements in src/ as ES modules and write tests under test/ that run with node --test. Run the tests and report the actual result. Do not use packages.
    verify: harness
  - id: docs
    role: builder
    title: Write user docs
    optional: true
  - id: api-check
    role: reviewer
    title: API contract review
    gate: review
    when: { changed: ["api/**"] }
  - id: review
    role: reviewer
    title: Code review
    gate: review
    rework: build
    skills: [code-review]
    goal: Review the changed files against the repository instructions and the requirements. Use P1 only for real blockers.
  - { id: exit, role: harness, title: Final check, gate: exit }
  - id: note
    role: writer
    title: Commit message draft
    skills: [commit-message]
`);

// 연결할 저장소: 지시에서는 말하지 않는 이름 규칙을 AGENTS.md 에 둔다.
await mkdir(repo, { recursive: true });
await writeFile(join(repo, 'AGENTS.md'), `# 저장소 규칙

- NAMING-1: 모듈이 내보내는(export) 함수 이름은 모두 snake_case 로 짓는다. 예: make_slug, parse_price. camelCase 는 쓰지 않는다.
- TEST-1: 테스트는 test/ 아래에 두고 node --test 로 돈다.
`);
await writeFile(join(repo, 'README.md'), '# slug\n');
const git = (...args) => execFileSync('git', ['-C', repo, ...args], { stdio: 'pipe' });
git('init', '-q', '-b', 'main');
git('-c', 'user.name=verify', '-c', 'user.email=verify@example.invalid', 'add', '.');
git('-c', 'user.name=verify', '-c', 'user.email=verify@example.invalid', 'commit', '-q', '-m', 'init');

const goal = `제목을 URL 슬러그로 바꾸는 모듈 (src/ 아래 새 파일)

## PRD
### 인수 조건
- AC-1: 영문 제목을 소문자로 바꾸고, 글자·숫자가 아닌 구간은 '-' 하나로 바꾼다. 예: "Hello, World!" → "hello-world"
- AC-2: 앞뒤의 '-' 는 지운다. 예: "  --Hi--  " → "hi"
`;

const env = { ...process.env, NEXUS_ROOT: fixture, NEXUS_DATA: data, NEXUS_STUDIO: resolve('studio/out'), PORT: '4787', NEXUS_PACE_MS: '0' };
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
  const sandbox = (await api('/api/sandbox/status', {})).json;
  assert(sandbox.ready, `샌드박스를 쓸 수 없습니다: ${sandbox.detail}${host ? '' : ' (Docker 를 쓸 수 없는 PC 에서는 --host)'}`);

  // optional 이 아닌 단계는 뺄 수 없다.
  const refused = await api('/api/runs', { sopId: 'review-fixture', goal, engine, repoPath: repo, skipSteps: ['review'] });
  assert.equal(refused.status, 400, JSON.stringify(refused.json));

  const started = await api('/api/runs', { sopId: 'review-fixture', goal, engine, repoPath: repo, skipSteps: ['docs'] });
  assert.equal(started.status, 200, JSON.stringify(started.json));
  const id = started.json.runId;
  const until = Date.now() + 20 * 60_000;
  let log = [];
  for (;;) {
    log = await events(id);
    if (log.some((e) => e.type === 'run.completed' || e.type === 'run.failed')) break;
    assert(Date.now() < until, `20분 안에 끝나지 않았습니다 (마지막 이벤트 ${log.at(-1)?.type})`);
    await new Promise((r) => setTimeout(r, 1000));
  }
  const failure = log.find((e) => e.type === 'run.failed');
  const reviews = log.filter((e) => e.type === 'review.checked');
  assert(!failure, `실행이 실패했습니다: ${failure?.reason}\n리뷰: ${JSON.stringify(reviews)}`);

  // 저장소 지침을 실행 시작에 한 번 읽었고, 기록에는 내용이 없다.
  const loaded = log.filter((e) => e.type === 'instructions.loaded');
  assert.equal(loaded.length, 1, '저장소 지침은 한 번만 읽는다');
  assert.deepEqual(loaded[0].files.map((f) => f.path), ['AGENTS.md']);
  const audit = await readFile(join(data, 'runs', id, 'audit.jsonl'), 'utf8');
  assert(!audit.includes('NAMING-1: 모듈이'), '지침의 내용은 감사 로그에 남지 않는다');

  // 사람이 뺀 단계와 조건에 맞지 않는 단계는 돌지 않았다.
  const skipped = Object.fromEntries(log.filter((e) => e.type === 'step.skipped').map((e) => [e.stepId, e.reason]));
  assert.deepEqual(skipped, { docs: 'excluded', 'api-check': 'condition' });
  assert(!log.some((e) => e.type === 'step.started' && (e.stepId === 'docs' || e.stepId === 'api-check')));

  // 읽기 전용 역할은 파일을 바꾸거나 명령을 실행하지 않았다(시도했다면 하네스가 막았다).
  const readOnly = new Set(['analyst', 'reviewer', 'writer']);
  const changed = log.filter((e) => (e.type === 'tool.write' || e.type === 'tool.command') && readOnly.has(e.role));
  assert.deepEqual(changed, [], '읽기 전용 역할의 쓰기·명령은 없어야 한다');
  const blockedReadOnly = log.filter((e) => e.type === 'guardrail.blocked' && e.rule === 'read_only_role').length;

  // 리뷰 게이트가 돌았고, 지적은 형식에 맞는다. P1 이 있었다면 구현으로 되돌아가 다시 했다.
  assert(reviews.length >= 1, '리뷰 게이트 결과가 있어야 한다');
  for (const r of reviews) {
    assert.equal(r.stepId, 'review');
    for (const f of r.findings) assert(['P1', 'P2', 'P3', 'P4', 'P5'].includes(f.priority) && f.message, JSON.stringify(f));
    assert.equal(r.blocking, r.findings.filter((f) => f.priority === 'P1').length);
  }
  const reworks = log.filter((e) => e.type === 'rework.started');
  assert.equal(reworks.length, reviews.filter((r) => r.blocking > 0).length, '리뷰의 P1 마다 재작업이 한 번');
  assert.equal(reviews.at(-1).blocking, 0, '마지막 리뷰에는 P1 이 없어야 한다');
  assert(log.findIndex((e) => e.type === 'exit.checked') > log.findLastIndex((e) => e.type === 'review.checked'), '완료 게이트는 리뷰 뒤에 판정한다');
  const exit = log.findLast((e) => e.type === 'exit.checked');
  assert.equal(exit.met, true, JSON.stringify(exit.items));

  // 구현은 지시에서 말하지 않은 저장소 지침(NAMING-1)을 따랐다.
  const workspace = join(data, 'runs', id, 'workspace');
  const sources = (await readdir(join(workspace, 'src'))).filter((f) => f.endsWith('.mjs') || f.endsWith('.js'));
  assert(sources.length > 0, 'src/ 에 모듈이 있어야 한다');
  const exported = [];
  for (const file of sources) {
    const text = await readFile(join(workspace, 'src', file), 'utf8');
    for (const m of text.matchAll(/export\s+(?:async\s+)?function\s+([A-Za-z0-9_$]+)|export\s+const\s+([A-Za-z0-9_$]+)\s*=/g)) exported.push(m[1] ?? m[2]);
    for (const m of text.matchAll(/export\s*\{([^}]*)\}/g)) {
      for (const part of m[1].split(',')) {
        const name = part.trim().split(/\s+as\s+/).at(-1)?.trim();
        if (name) exported.push(name);
      }
    }
  }
  assert(exported.length > 0, '내보내는 함수가 있어야 한다');
  for (const name of exported) assert.match(name, /^[a-z0-9_]+$/, `NAMING-1: ${name} 은 snake_case 여야 한다`);

  // 시작할 때의 스킬을 실행 설정 스냅샷에 고정했다.
  const snapshot = JSON.parse(await readFile(join(data, 'runs', id, 'run.json'), 'utf8'));
  assert(snapshot.skills?.skills?.some((s) => s.meta.name === 'code-review' && s.references?.length > 0), '스킬이 고정돼야 한다');
  assert.deepEqual(snapshot.sop.skip, ['docs']);

  // 원본 저장소는 그대로다(커밋은 사람이 한다).
  assert.equal(git('status', '--porcelain').toString().trim(), '');

  const note = log.filter((e) => e.type === 'agent.message' && e.role === 'writer').map((e) => e.text).join('\n');
  const result = {
    passed: true,
    engine,
    runtime: host ? 'host' : 'docker',
    run: id,
    reviews: reviews.map((r) => ({ round: r.round, blocking: r.blocking, findings: r.findings.length })),
    reworks: reworks.length,
    blockedReadOnly,
    exported,
    at: new Date().toISOString(),
  };
  await writeFile(resolve('.nexus/review-verification.json'), JSON.stringify(result, null, 2));
  console.log(
    `PASS: review gate (${engine}, ${host ? 'host' : 'docker'}); AGENTS.md was captured once and followed (${exported.join(', ')}), ` +
      `the excluded and unmatched steps were skipped, read-only roles changed nothing (blocked attempts: ${blockedReadOnly}), ` +
      `${reviews.length} review(s) with ${reworks.length} rework(s), exit gate met.` +
      (note ? `\n--- commit note draft ---\n${note.slice(0, 600)}` : ''),
  );
} finally {
  server.kill();
}
