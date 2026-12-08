// Browser acceptance test for the project brief screen ("프로젝트 설정"). No AI engine is called:
// it checks that templates fill the form, edits survive template changes, the brief becomes the SOP goal,
// the matching harness preset is applied, and the brief is restored next time. Host execution requires --host.
// Install browser test tooling separately: npm install --prefix .nexus/browser-check --no-save playwright
import assert from 'node:assert/strict';
import { cp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { spawn } from 'node:child_process';
import { resolve, join } from 'node:path';
import { chromium } from '../.nexus/browser-check/node_modules/playwright/index.mjs';

const fixture = resolve('.nexus/brief-fixture');
const runtime = process.argv.includes('--host') ? 'host' : 'docker';
await rm(fixture, { recursive: true, force: true });
await mkdir(fixture, { recursive: true });
for (const name of ['sops', 'skills', 'templates', 'engines.toml']) await cp(name, join(fixture, name), { recursive: true });
// 프로젝트 하네스와 같되, 실행 위치만 인자에 맞춘다.
const harness = (await readFile('harness.toml', 'utf8')).replace(/^runtime = ".*"$/m, `runtime = "${runtime}"`);
await writeFile(join(fixture, 'harness.toml'), harness);
// 파일을 추가하면 목록에 나타나는지 확인할 템플릿
await writeFile(join(fixture, 'templates/brief/industry/zz-fixture.md'), '---\nname: 검증용 업종\ndescription: 파일 추가 확인\nsummary: 검증용 요약\n---\n\n## PRD\n- 검증용 요구사항\n');

const server = spawn(resolve('target/debug/nexusforge.exe'), [], { windowsHide: true,
  env: { ...process.env, NEXUS_ROOT: fixture, NEXUS_DATA: join(fixture, 'data'), NEXUS_STUDIO: resolve('studio/out'), PORT: '4780', NEXUS_PACE_MS: '0' },
  stdio: ['ignore', 'pipe', 'pipe'],
});
server.stdout.on('data', (data) => process.stdout.write(data));
server.stderr.on('data', (data) => process.stderr.write(data));
let browser;
try {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch('http://127.0.0.1:4780/api/bootstrap')).ok) break; } catch {}
    await new Promise((done) => setTimeout(done, 100));
  }
  const boot = await (await fetch('http://127.0.0.1:4780/api/bootstrap')).json();
  const kinds = (kind) => boot.briefTemplates.filter((t) => t.kind === kind);
  assert(kinds('industry').length >= 5 && kinds('architecture').length >= 4 && kinds('language').length >= 5);
  // 너무 긴 브리프는 서버가 거절한다.
  const long = await fetch('http://127.0.0.1:4780/api/runs', { method: 'POST', headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ sopId: 'fullstack-feature', goal: '가'.repeat(20_001) }) });
  assert.equal(long.status, 400);

  browser = await chromium.launch({ headless: true, executablePath: 'C:/Program Files/Google/Chrome/Application/chrome.exe' });
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('http://127.0.0.1:4780');
  await page.getByRole('tab', { name: 'SOP 실행', exact: true }).click();
  await page.getByLabel('SOP 선택').selectOption('fullstack-feature');
  await page.getByLabel('SOP AI 엔진 선택').selectOption('');

  const dialog = page.getByRole('dialog', { name: '프로젝트 설정' });
  const field = (name) => dialog.getByLabel(name, { exact: true });
  const pickIn = (group, name) => dialog.getByRole('group', { name: group, exact: true }).getByRole('button', { name });
  await page.getByRole('button', { name: /^프로젝트 설정/ }).click();
  await dialog.waitFor();
  assert(await pickIn('업종', /검증용 업종/).isVisible(), '추가한 템플릿 파일이 목록에 나타난다');
  assert(await dialog.getByRole('button', { name: '적용', exact: true }).isDisabled(), '요약 없이는 적용할 수 없다');

  // 템플릿을 고르면 초안이 채워진다.
  await pickIn('업종', /커머스/).click();
  assert((await field('한 줄 요약').inputValue()).includes('온라인 상점'));
  assert((await field('PRD (요구사항)').inputValue()).includes('장바구니'));
  await pickIn('아키텍처', /정적 웹앱/).click();
  await pickIn('언어 · 프레임워크', /JavaScript/).click();
  assert((await field('Design stack (기술 스택)').inputValue()).includes('localStorage'));
  assert((await field('Design stack (기술 스택)').inputValue()).includes('node:test'));
  assert((await field('Architecture (구조)').inputValue()).includes('도메인 모델') && (await field('Architecture (구조)').inputValue()).includes('src/domain/'));
  assert((await field('Coding convention (코딩 규칙)').inputValue()).includes('camelCase'));
  await page.screenshot({ path: '.nexus/brief-filled.png', fullPage: true });

  // 직접 고친 칸은 템플릿을 바꿔도 남고, 손대지 않은 칸만 바뀐다.
  await field('Coding convention (코딩 규칙)').fill('- 우리 팀 규칙: 함수는 30줄을 넘기지 않는다');
  await pickIn('언어 · 프레임워크', /Rust/).click();
  assert.equal(await field('Coding convention (코딩 규칙)').inputValue(), '- 우리 팀 규칙: 함수는 30줄을 넘기지 않는다');
  assert((await field('Design stack (기술 스택)').inputValue()).includes('cargo'));
  await dialog.getByRole('button', { name: '템플릿으로 되돌리기' }).click();
  assert((await field('Coding convention (코딩 규칙)').inputValue()).includes('unwrap'));
  await pickIn('언어 · 프레임워크', /JavaScript/).click();
  await field('한 줄 요약').fill('동네 빵집 온라인 주문 MVP');
  await pickIn('업종', /SaaS/).click();
  assert.equal(await field('한 줄 요약').inputValue(), '동네 빵집 온라인 주문 MVP', '직접 쓴 요약은 업종을 바꿔도 남는다');
  await pickIn('업종', /커머스/).click();
  assert((await dialog.locator('.brief-harness').textContent()).includes('Node.js'));

  // 적용하면 목표와 하네스가 함께 정해진다.
  await dialog.getByRole('button', { name: '적용', exact: true }).click();
  await dialog.waitFor({ state: 'detached' });
  assert.equal(await page.getByLabel('목표', { exact: true }).inputValue(), '동네 빵집 온라인 주문 MVP');
  await page.locator('.harness-btn.is-applied', { hasText: 'Node.js' }).waitFor();
  await page.screenshot({ path: '.nexus/brief-applied.png', fullPage: true });

  // 실행하면 브리프 전체가 목표로 전달된다(시뮬레이션 에이전트, 엔진 호출 없음).
  await page.getByRole('button', { name: '실행', exact: true }).click();
  const started = page.locator('.tl-row', { hasText: '동네 빵집 온라인 주문 MVP' }).first();
  await started.waitFor({ timeout: 60_000 });
  await started.getByText('브리프 전체 보기').click();
  const sent = await started.locator('pre').textContent();
  for (const part of ['## PRD', '장바구니', '## Design stack', 'localStorage', '## Architecture', '## Coding convention', 'camelCase']) {
    assert(sent.includes(part), `목표에 '${part}' 이(가) 있어야 한다`);
  }
  assert(sent.startsWith('동네 빵집 온라인 주문 MVP\n'));
  await page.screenshot({ path: '.nexus/brief-run.png', fullPage: true });

  // 새로 열어도 지난번 내용을 불러온다.
  await page.reload();
  await page.getByRole('button', { name: /^프로젝트 설정/ }).click();
  await dialog.waitFor();
  assert((await dialog.locator('.brief-restored').textContent()).includes('불러왔습니다'));
  assert.equal(await field('한 줄 요약').inputValue(), '동네 빵집 온라인 주문 MVP');
  assert(await pickIn('업종', /커머스/).getAttribute('aria-pressed') === 'true');
  assert.deepEqual(errors, []);
  console.log(`PASS: project brief (${runtime}); templates fill the form, manual edits survive, brief becomes the goal with the matching harness, draft is restored; no browser errors.`);
} finally {
  await browser?.close();
  server.kill();
}
