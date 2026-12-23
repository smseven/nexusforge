// 스택별 샌드박스 이미지를 실제 AI 엔진으로 확인한다(구독 CLI 사용, 스택마다 수 분~수십 분 걸린다).
// 1) 이미지가 없거나 정의가 바뀌었으면 Studio 와 같은 API(/api/sandbox/build)로 만든다.
// 2) 그 스택의 프리셋 하네스로 SOP(골격 → 구현 → 완료 조건)를 끝까지 돌린다. 네트워크가 막힌 컨테이너에서
//    받아 둔 패키지만으로 빌드·테스트·커버리지가 되는지, 빌드 캐시가 결과 파일에 섞이지 않는지 본다.
// 포트 4788 에 서버를 따로 띄운다. Docker 가 필요하다(이 검증은 호스트 실행으로 대신할 수 없다).
// 사용: node scripts/verify-images.mjs [스택 id ...] [--rebuild]
//   스택 id: rust go spring-boot typescript-nextjs tauri (생략하면 전부)
import assert from 'node:assert/strict';
import { cp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { spawn } from 'node:child_process';
import { join, resolve } from 'node:path';
import { serverBinary } from './lib/env.mjs';

const base = 'http://127.0.0.1:4788';
const engine = process.env.NEXUS_ENGINE ?? 'claude';
const rebuild = process.argv.includes('--rebuild');
const fixture = resolve('.nexus/images-check');
const data = join(fixture, 'data');

/** 스택마다: 쓸 스킬, 목표, 결과에서 확인할 파일. 목표는 그 스택에서 받아 둔 패키지를 쓰게 한다. */
const STACKS = {
  rust: {
    skill: 'rust-service',
    goal: `슬러그 서비스 (Rust)

## PRD
- AC-1: slugify(text) 는 영문·숫자만 남기고 소문자로 바꾸며, 나머지는 하이픈 하나로 잇는다. 앞뒤 하이픈은 없다. 예: "Hello, World!" → "hello-world"
- AC-2: axum 으로 GET /slug?text=... 가 {"slug": "..."} JSON 을 돌려준다. text 가 없으면 400.

## Design stack
- 라이브러리 크레이트(src/lib.rs)와 얇은 src/main.rs. axum 0.8, tokio, serde.`,
    expect: ['Cargo.toml', 'src/lib.rs'],
  },
  go: {
    skill: 'go-service',
    goal: `슬러그 서비스 (Go)

## PRD
- AC-1: Slugify(text) 는 영문·숫자만 남기고 소문자로 바꾸며, 나머지는 하이픈 하나로 잇는다. 앞뒤 하이픈은 없다. 예: "Hello, World!" → "hello-world"
- AC-2: chi 라우터로 GET /slug?text=... 가 {"slug": "..."} JSON 을 돌려준다. text 가 없으면 400.

## Design stack
- 모듈 이름 example.com/slug. 로직은 slug 패키지, HTTP 는 api 패키지, 얇은 cmd/server/main.go. 테스트는 testify.`,
    expect: ['go.mod', 'go.sum'],
  },
  'spring-boot': {
    skill: 'spring-boot-ddd',
    goal: `슬러그 API (Spring Boot)

## PRD
- AC-1: SlugService.slugify(text) 는 영문·숫자만 남기고 소문자로 바꾸며, 나머지는 하이픈 하나로 잇는다. 앞뒤 하이픈은 없다. 예: "Hello, World!" → "hello-world"
- AC-2: GET /api/slug?text=... 가 {"slug": "..."} JSON 을 돌려준다. text 가 비어 있으면 400.

## Design stack
- Java 21, Spring Boot 4.1.3, Gradle(build.gradle.kts). 패키지 com.example.slug. 서비스는 스프링 없이 단위 테스트한다.`,
    expect: ['build.gradle.kts', 'settings.gradle.kts'],
  },
  'typescript-nextjs': {
    skill: 'nextjs-app-router',
    goal: `할 일 목록 (Next.js)

## PRD
- AC-1: openapi.yaml 에 GET /todos(응답: id 정수, title 문자열, done 불리언의 배열)를 정의하고, orval 로 react-query 훅과 axios 클라이언트, MSW 목을 생성한다(api/generated*.ts).
- AC-2: TodoList 클라이언트 컴포넌트는 생성된 훅으로 목록을 그리고, 불러오는 중·오류·빈 목록을 보여 준다. MSW 목으로 테스트한다.
- AC-3: app/page.tsx 가 TodoList 를 그리고, QueryClientProvider 는 components/Providers.tsx 에서 감싼다.

## Design stack
- Next.js 16 App Router, React 19, TanStack Query v5, orval, Vitest + Testing Library.`,
    expect: ['openapi.yaml', 'api/generated.ts', 'package.json'],
  },
  tauri: {
    skill: 'tauri-desktop',
    goal: `단어 세기 데스크톱 앱 (Tauri)

## PRD
- AC-1: Rust 명령 word_count(text) 는 공백으로 나눈 단어 수를 돌려준다. 빈 문자열은 0. 로직은 순수 함수로 두고 단위 테스트한다.
- AC-2: React 화면에서 글을 입력하고 버튼을 누르면 단어 수를 보여 준다. invoke 는 주입받은 함수로 감싸 테스트에서 바꿔 끼운다.

## Design stack
- Tauri 2(src-tauri), React 19 + Vite + TypeScript. 설치 파일은 만들지 않는다.`,
    expect: ['src-tauri/Cargo.toml', 'src-tauri/tauri.conf.json', 'package.json'],
  },
};
// 결과 파일 목록에 나오면 안 되는 빌드 캐시 폴더
const CACHE_PREFIXES = ['target/', '.cache/', 'build/', '.gradle/', 'node_modules/', '.next/', 'coverage/', 'dist/', 'src-tauri/target/'];

const wanted = process.argv.slice(2).filter((a) => !a.startsWith('--'));
const stacks = wanted.length > 0 ? wanted : Object.keys(STACKS);
for (const id of stacks) assert(STACKS[id], `알 수 없는 스택: ${id}`);

await rm(fixture, { recursive: true, force: true });
await mkdir(data, { recursive: true });
for (const name of ['sops', 'skills', 'templates', 'engines.toml', 'harness.toml']) await cp(name, join(fixture, name), { recursive: true });
for (const id of stacks) {
  await writeFile(join(fixture, `sops/images-${id}.yaml`), `id: images-${id}
name: Image check (${id})
description: Real AI work in the ${id} sandbox image
roles:
  - { id: builder, name: Builder, title: Scaffold and implement, kind: agent }
  - { id: harness, name: Harness, title: Verify, kind: harness }
steps:
  - id: scaffold
    role: builder
    title: Scaffold
    goal: Create the project skeleton for this stack (build files, configuration, one trivial source file and one passing test) following the loaded skill. Make the post-edit checks pass. Do not implement the features yet.
    skills: [${STACKS[id].skill}]
    verify: harness
  - id: implement
    role: builder
    title: Implement and test
    goal: Implement every requirement in the goal with tests whose names include the requirement ID (for example AC-1). Run the tests and report the actual result. Keep line coverage at or above the harness minimum.
    skills: [${STACKS[id].skill}]
    verify: harness
  - { id: exit, role: harness, title: Final check, gate: exit }
`);
}

const env = { ...process.env, NEXUS_ROOT: fixture, NEXUS_DATA: data, NEXUS_STUDIO: resolve('studio/out'), PORT: '4788', NEXUS_PACE_MS: '0' };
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
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const minutes = (since) => `${((Date.now() - since) / 60000).toFixed(1)}분`;

const report = { engine, at: new Date().toISOString(), stacks: {} };
try {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${base}/api/bootstrap`)).ok) break; } catch {}
    await sleep(100);
  }
  const boot = (await api('/api/bootstrap')).json;
  assert(boot.engines.find((e) => e.id === engine)?.available, `'${engine}' CLI 가 필요합니다`);

  for (const id of stacks) {
    const started = Date.now();
    const generated = await api('/api/harness/generate', { presets: [id], level: 'standard' });
    assert.equal(generated.status, 200, JSON.stringify(generated.json));
    const harnessToml = generated.json.toml;
    assert(generated.json.config.sandbox.packages.length > 0, `${id}: 프리셋이 받아 둔 패키지를 알려야 한다`);

    // 1) 이미지
    let status = (await api('/api/sandbox/status', { harnessToml })).json;
    assert.equal(status.runtime, 'docker');
    assert(status.definition?.id, `${id}: 이미지 정의가 있어야 한다 (${status.image})`);
    if (rebuild || !status.ready || status.outdated) {
      console.log(`[${id}] 이미지 만들기 시작 (${status.image}${status.outdated ? ', 정의가 바뀜' : ''})`);
      const build = await api('/api/sandbox/build', { harnessToml });
      assert.equal(build.status, 200, JSON.stringify(build.json));
      assert.equal((await api('/api/sandbox/build', { harnessToml })).status, 409, '같은 이미지를 두 번 만들지 않는다');
      for (;;) {
        await sleep(5000);
        status = (await api('/api/sandbox/status', { harnessToml })).json;
        if (status.build?.state !== 'running') break;
        assert(Date.now() - started < 90 * 60_000, `${id}: 이미지 만들기가 90분 안에 끝나지 않았다`);
      }
      assert.equal(status.build.state, 'done', `${id}: ${status.build.error}\n${status.build.log.slice(-15).join('\n')}`);
      console.log(`[${id}] 이미지 만듦 (${minutes(started)})`);
    }
    assert(status.ready, `${id}: ${status.detail}`);
    assert.equal(status.outdated, false, `${id}: 만든 이미지가 지금 정의와 같아야 한다`);

    // 2) 실제 엔진 SOP
    const runStarted = Date.now();
    const run = await api('/api/runs', { sopId: `images-${id}`, goal: STACKS[id].goal, harnessToml, engine });
    assert.equal(run.status, 200, JSON.stringify(run.json));
    const runId = run.json.runId;
    let log = [];
    for (;;) {
      await sleep(3000);
      log = await events(runId);
      if (log.some((e) => e.type === 'run.completed' || e.type === 'run.failed')) break;
      assert(Date.now() - runStarted < 60 * 60_000, `${id}: SOP 가 60분 안에 끝나지 않았다 (마지막 이벤트 ${log.at(-1)?.type})`);
    }
    const failed = log.find((e) => e.type === 'run.failed');
    const exit = log.find((e) => e.type === 'exit.checked');
    const hooks = log.filter((e) => e.type === 'hook.result');
    const lastHook = hooks.at(-1);
    assert(!failed, `${id}: 실행이 실패했다: ${failed?.reason}\n완료 조건: ${JSON.stringify(exit?.items)}\n마지막 검증: ${JSON.stringify(lastHook?.result?.diagnostics?.slice(0, 5))}`);
    assert.equal(exit.met, true, JSON.stringify(exit.items));
    const coverage = exit.items.find((i) => i.label.includes('커버리지'));
    assert(coverage?.ok, `${id}: 커버리지를 읽어 기준을 넘어야 한다: ${JSON.stringify(coverage)}`);
    const preExit = hooks.find((e) => e.phase === 'pre_exit');
    assert(preExit?.result.passed && preExit.result.commands.length > 0, `${id}: 완료 직전 검증이 실제로 돌아 통과해야 한다`);
    assert(hooks.some((e) => e.phase === 'post_edit'), `${id}: 파일을 쓸 때마다 검증이 돌아야 한다`);
    const requirements = log.find((e) => e.type === 'requirements.checked');

    // 3) 결과 파일에는 빌드 캐시가 없다
    const files = (await api(`/api/runs/${runId}/files`)).json.files.map((f) => f.path);
    const leaked = files.filter((p) => CACHE_PREFIXES.some((prefix) => p.startsWith(prefix)));
    assert.deepEqual(leaked, [], `${id}: 빌드 캐시가 결과 파일에 섞였다`);
    for (const path of STACKS[id].expect) assert(files.includes(path), `${id}: ${path} 이(가) 있어야 한다. 파일: ${files.join(', ')}`);

    const calls = log.filter((e) => e.type === 'engine.call').length;
    const blocked = log.filter((e) => e.type === 'guardrail.blocked').map((e) => `${e.rule}:${e.target}`);
    const retries = log.filter((e) => e.type === 'selfheal.retry').length;
    report.stacks[id] = {
      run: runId,
      image: status.image,
      minutes: Number(((Date.now() - runStarted) / 60000).toFixed(1)),
      coverage: coverage.detail,
      requirements: requirements?.items.map((i) => `${i.id}:${i.status}`) ?? [],
      engineCalls: calls,
      selfHealRetries: retries,
      blocked,
      files: files.length,
    };
    console.log(`[${id}] 완료: ${coverage.detail}, 요구사항 ${report.stacks[id].requirements.join(' ')}, 엔진 호출 ${calls}번, 자가 수정 ${retries}번, ${minutes(runStarted)}`);
    await writeFile(resolve('.nexus/images-verification.json'), JSON.stringify(report, null, 2));
  }
  report.passed = true;
  await writeFile(resolve('.nexus/images-verification.json'), JSON.stringify(report, null, 2));
  console.log(`PASS: sandbox images (${engine}, docker): ${stacks.join(', ')} built offline in their images through scaffold, implementation and the exit gate with coverage; build caches stayed out of the result files.`);
} finally {
  server.kill();
}
