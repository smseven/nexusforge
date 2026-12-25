// 실사용 편의 기능을 브라우저와 실제 엔진으로 확인한다.
// - 승인 카드의 산출물 바로가기, 반려 뒤 다시 요청한 승인의 "바뀐 내용"
// - 체크포인트 되돌리기와 재개, 탭 제목의 [승인 대기] 표시
// - 작업 결과 꺼내기(ZIP, 폴더로 내보내기), 지난 실행 고정·거르기·한꺼번에 정리
// - 완료한 SOP 를 같은 작업 폴더에서 대화로 이어 가기(실제 엔진), 엔진 호출 진행 표시(회차·경과·수신 바이트)
// - 프로젝트 설정의 요구사항 번호 붙이기, 브리프 파일 저장·불러오기, AI 초안(실제 엔진), 엔진 점검, 통계 화면
// 서버를 포트 4790 에 따로 띄운다. Docker 를 쓸 수 없는 PC 에서만 --host 를 붙인다.
// Claude Code 안에서 돌릴 때는 CLAUDECODE 를 지운 환경으로 서버를 띄운다(이 스크립트가 한다).
// 브라우저 도구: npm install --prefix .nexus/browser-check --no-save playwright
import assert from 'node:assert/strict';
import { cp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { spawn } from 'node:child_process';
import { delimiter, join, resolve } from 'node:path';
import { homedir } from 'node:os';
import { chromium } from '../.nexus/browser-check/node_modules/playwright/index.mjs';
import { chromeOptions, serverBinary, watchPage } from './lib/env.mjs';

const PORT = 4790;
const URL = `http://127.0.0.1:${PORT}`;
const fixture = resolve('.nexus/roadmap-fixture');
const runtime = process.argv.includes('--host') ? 'host' : 'docker';
await rm(fixture, { recursive: true, force: true });
await mkdir(fixture, { recursive: true });
for (const name of ['sops', 'skills', 'templates', 'engines.toml']) await cp(name, join(fixture, name), { recursive: true });
const harness = (await readFile('harness.toml', 'utf8')).replace(/^runtime = ".*"$/m, `runtime = "${runtime}"`);
await writeFile(join(fixture, 'harness.toml'), harness);

const env = { ...process.env, PATH: join(homedir(), '.local', 'bin') + delimiter + process.env.PATH,
  NEXUS_ROOT: fixture, NEXUS_DATA: join(fixture, 'data'), NEXUS_STUDIO: resolve('studio/out'), PORT: String(PORT), NEXUS_PACE_MS: '0' };
delete env.CLAUDECODE;
const server = spawn(serverBinary(), [], { windowsHide: true, env, stdio: ['ignore', 'pipe', 'pipe'] });
server.stdout.on('data', (d) => process.stdout.write(d));
server.stderr.on('data', (d) => process.stderr.write(d));
const api = async (path, body) => {
  const res = await fetch(URL + path, body === undefined ? undefined : { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  return { status: res.status, body: await res.json().catch(() => null) };
};
const report = {};
let browser;
try {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${URL}/api/bootstrap`)).ok) break; } catch {}
    await new Promise((done) => setTimeout(done, 100));
  }
  browser = await chromium.launch(chromeOptions());
  const context = await browser.newContext({ viewport: { width: 1600, height: 1000 }, acceptDownloads: true });
  const page = await context.newPage();
  const errors = [];
  watchPage(page, errors);
  await page.goto(URL);

  // ---------- SOP(시뮬레이션): 승인 카드, 반려와 다시 요청, 되돌리기 ----------
  await page.getByRole('tab', { name: 'SOP 실행', exact: true }).click();
  await page.getByLabel('SOP 선택').selectOption('fullstack-feature');
  await page.getByLabel('SOP AI 엔진 선택').selectOption('');
  assert(await page.getByRole('button', { name: '목표에 자료 붙이기' }).isDisabled(), '시뮬레이션에는 자료를 붙일 수 없다');
  await page.getByLabel('목표', { exact: true }).fill('슬러그 함수 (roadmap 검증)');
  await page.getByRole('button', { name: '실행', exact: true }).click();
  const card = page.locator('.approval');
  await card.waitFor({ timeout: 60_000 });
  assert.match(await page.title(), /^\[승인 대기\]/, '승인을 기다리는 동안 탭 제목에 표시한다');
  const chips = card.locator('.approval-files .file-chip');
  await chips.first().waitFor();
  const firstFile = (await chips.first().textContent()).trim();
  await chips.first().click();
  await page.locator('.file-head code', { hasText: firstFile }).waitFor();
  report.approvalFiles = await chips.allTextContents().catch(() => []);
  await page.getByRole('tab', { name: /타임라인/ }).click();
  await card.getByLabel('반려 사유').fill('함수 이름을 더 짧게');
  await card.getByRole('button', { name: '반려', exact: true }).click();
  await page.getByRole('button', { name: '실패한 단계부터 다시' }).click();
  await card.waitFor({ timeout: 60_000 });
  await card.locator('.approval-rework').waitFor();
  assert((await card.locator('.approval-rework').textContent()).includes('함수 이름을 더 짧게'));
  await page.screenshot({ path: '.nexus/roadmap-approval.png', fullPage: true });
  await card.getByRole('button', { name: '승인', exact: true }).click();
  await page.locator('.run-status.rs-completed').waitFor({ timeout: 120_000 });
  assert.equal(await page.title(), 'NexusForge Studio');
  const runId = (await api('/api/runs')).body.runs[0].id;

  // 산출물 꺼내기: ZIP, 폴더로 내보내기
  await page.getByRole('tab', { name: '산출물', exact: true }).click();
  // 승인 카드에서 연 파일이 아직 열려 있다. 목록으로 돌아간다.
  await page.getByRole('button', { name: '← 목록' }).click();
  await page.locator('.file-list li').first().waitFor();
  const [download] = await Promise.all([page.waitForEvent('download'), page.getByRole('button', { name: 'ZIP 받기' }).click()]);
  // 다 받으면 알림이 뜨고 버튼은 원래대로 돌아온다.
  await page.locator('.toast', { hasText: 'ZIP 을 받았습니다' }).waitFor();
  await page.getByRole('button', { name: 'ZIP 받기' }).waitFor();
  const zip = await readFile(await download.path());
  assert.equal(zip.subarray(0, 2).toString(), 'PK');
  const out = join(fixture, 'exported');
  await mkdir(out, { recursive: true });
  await page.getByRole('button', { name: '폴더로 내보내기' }).click();
  const picker = page.getByRole('dialog', { name: '내보낼 폴더 고르기' });
  await picker.locator('.folder-list li').first().waitFor();
  await picker.getByLabel('폴더 경로').fill(out);
  await picker.getByLabel('폴더 경로').press('Enter');
  await picker.locator('.msg-warn, .folder-list').first().waitFor();
  await picker.getByRole('button', { name: '이 폴더 선택', exact: true }).click();
  await page.locator('.toast', { hasText: '내보냈습니다' }).waitFor();
  assert(existsSync(join(out, `nexusforge-${runId}`, firstFile)), '내보낸 폴더에 산출물이 있다');

  // 첫 체크포인트로 되돌리고 재개하면 다시 승인을 요청한다.
  await page.getByRole('tab', { name: /타임라인/ }).click();
  const filesBefore = (await api(`/api/runs/${runId}/files`)).body.files.length;
  await page.getByRole('button', { name: '이 시점으로 되돌리기' }).first().click();
  await page.locator('.restore-ask').getByRole('button', { name: '되돌리기', exact: true }).click();
  await page.locator('.run-status.rs-stopped').waitFor({ timeout: 30_000 });
  await page.locator('.tl-row', { hasText: '체크포인트' }).filter({ hasText: '로 되돌렸습니다' }).waitFor();
  assert((await api(`/api/runs/${runId}/files`)).body.files.length < filesBefore, '뒤에 만든 파일이 사라진다');
  await page.screenshot({ path: '.nexus/roadmap-restored.png', fullPage: true });
  await page.getByRole('button', { name: '재개', exact: true }).click();
  await card.waitFor({ timeout: 60_000 });
  await card.getByRole('button', { name: '승인', exact: true }).click();
  await page.locator('.run-status.rs-completed').waitFor({ timeout: 120_000 });
  assert.equal((await api(`/api/runs/${runId}/files`)).body.files.length, filesBefore);

  // ---------- 지난 실행: 고정, 거르기, 한꺼번에 정리 ----------
  await page.getByRole('button', { name: '새로 실행', exact: true }).click();
  await card.waitFor({ timeout: 60_000 });
  await page.getByRole('button', { name: '중단', exact: true }).click();
  await page.getByRole('button', { name: '재개', exact: true }).waitFor();
  const extraId = (await api('/api/runs')).body.runs[0].id;
  // 화면에서 놓아 두어야 지울 수 있다: 대화 모드로 옮겨도 SOP 실행은 붙들려 있으므로 앞선 실행을 다시 연다.
  const history = page.getByRole('dialog', { name: '지난 실행' });
  await page.getByRole('button', { name: '지난 실행', exact: true }).click();
  await history.locator('.history-list li').nth(1).getByRole('button', { name: /열기$/ }).click();
  await page.getByRole('button', { name: '지난 실행', exact: true }).click();
  await history.locator('.history-list li').first().waitFor();
  const rows = history.locator('.history-list li');
  assert.equal(await rows.count(), 2);
  await history.locator('.history-list li.is-current .pin').click();
  await history.locator('.pin.is-on').waitFor();
  await history.getByRole('button', { name: '고정', exact: true }).click();
  assert.equal(await rows.count(), 1);
  await history.getByRole('button', { name: '전체', exact: true }).click();
  // 고정한 실행과 화면에 열린 실행은 빠지고, 나머지 시뮬레이션 실행 하나만 정리 대상이다.
  await history.getByRole('button', { name: '시뮬레이션 실행 정리 1' }).click();
  await history.locator('.history-confirm').getByRole('button', { name: '지우기' }).click();
  await history.locator('[role=status]', { hasText: '지웠습니다' }).waitFor();
  await page.screenshot({ path: '.nexus/roadmap-history.png', fullPage: true });
  const left = (await api('/api/runs')).body.runs.map((r) => r.id);
  assert(!left.includes(extraId), '고정하지 않았고 열려 있지 않은 시뮬레이션 실행을 지운다');
  assert(left.includes(runId), '고정했고 열려 있는 실행은 남는다');
  await api(`/api/runs/${runId}/pin`, { pinned: false });
  await page.keyboard.press('Escape');

  // ---------- 통계, 엔진 점검(실제 호출) ----------
  await page.getByRole('button', { name: '통계', exact: true }).click();
  const stats = page.getByRole('dialog', { name: '실행 통계' });
  await stats.locator('.stat-tile').first().waitFor();
  assert((await stats.textContent()).includes('시뮬레이션 에이전트의 실행'), '시뮬레이션 실행은 따로 센다');
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: '엔진 점검', exact: true }).click();
  const engines = page.getByRole('dialog', { name: '엔진 점검' });
  const claudeCard = engines.locator('.engine-card', { hasText: 'Claude' });
  await claudeCard.getByRole('button', { name: '점검', exact: true }).click();
  await claudeCard.locator('.engine-check').waitFor({ timeout: 120_000 });
  report.engineCheck = await claudeCard.locator('.engine-check').textContent();
  assert(report.engineCheck.includes('✓ 시험 호출'), report.engineCheck);
  await page.screenshot({ path: '.nexus/roadmap-engines.png', fullPage: true });
  await page.keyboard.press('Escape');

  // ---------- 프로젝트 설정: 번호 붙이기, 파일 저장·불러오기, AI 초안 ----------
  const projectDir = join(fixture, 'project');
  await mkdir(projectDir, { recursive: true });
  await page.getByRole('button', { name: /^프로젝트 설정/ }).click();
  const brief = page.getByRole('dialog', { name: '프로젝트 설정' });
  await brief.getByLabel('한 줄 요약', { exact: true }).fill('번호 확인');
  await brief.getByLabel('PRD (요구사항)', { exact: true }).fill('### 인수 조건\n- 목록이 보인다\n- 추가할 수 있다');
  await brief.getByRole('button', { name: '요구사항 번호 붙이기' }).click();
  await brief.locator('.msg-ok', { hasText: '2개에 ID' }).waitFor();
  assert.equal(await brief.getByLabel('PRD (요구사항)', { exact: true }).inputValue(), '### 인수 조건\n- AC-1: 목록이 보인다\n- AC-2: 추가할 수 있다');
  await brief.getByLabel('브리프 파일 폴더').fill(projectDir);
  await brief.getByRole('button', { name: '저장', exact: true }).click();
  await brief.locator('.msg-ok', { hasText: '저장했습니다' }).waitFor();
  assert((await readFile(join(projectDir, '.nexus-brief.md'), 'utf8')).includes('AC-2: 추가할 수 있다'));
  await brief.getByLabel('한 줄 요약', { exact: true }).fill('고친 요약');
  await brief.getByRole('button', { name: '저장', exact: true }).click();
  await brief.getByRole('button', { name: '덮어쓰기' }).waitFor();
  await brief.getByRole('button', { name: '불러오기', exact: true }).click();
  await brief.locator('.msg-ok', { hasText: '불러왔습니다' }).waitFor();
  assert.equal(await brief.getByLabel('한 줄 요약', { exact: true }).inputValue(), '번호 확인');
  // AI 초안은 직접 고친 칸을 그대로 두므로, 불러온 칸을 템플릿으로 되돌린 뒤 받는다.
  const reset = brief.getByRole('button', { name: '템플릿으로 되돌리기' });
  while ((await reset.count()) > 0) await reset.first().click();
  await brief.getByLabel('한 줄 요약', { exact: true }).fill('동네 빵집이 하루 전에 빵 예약을 받는 웹앱. 사장님 한 명이 관리한다.');
  await brief.getByLabel('초안을 쓸 AI 엔진').selectOption('claude');
  await brief.getByRole('button', { name: 'AI 로 나머지 채우기' }).click();
  await brief.locator('.brief-ai small').waitFor({ timeout: 300_000 });
  assert(await brief.getByText('AI 가 초안을 썼습니다').isVisible(), await brief.locator('.brief-ai small').innerText());
  const prd = await brief.getByLabel('PRD (요구사항)', { exact: true }).inputValue();
  report.draftAcceptance = (prd.match(/AC-\d+/g) ?? []).length;
  assert(report.draftAcceptance >= 3, `초안의 인수 조건에 ID 가 붙어야 한다:\n${prd}`);
  await page.screenshot({ path: '.nexus/roadmap-brief.png', fullPage: true });
  await page.keyboard.press('Escape');

  // ---------- 완료한 SOP 를 대화로 이어 가기(실제 엔진), 진행 표시 ----------
  await page.getByRole('tab', { name: '대화형 개발', exact: true }).click();
  await page.getByLabel('AI 엔진 선택', { exact: true }).selectOption('claude');
  await page.getByLabel('AI 모델 선택', { exact: true }).selectOption('claude-haiku-5-5');
  await page.getByRole('tab', { name: 'SOP 실행', exact: true }).click();
  await page.getByRole('button', { name: '이 작업 폴더에서 대화 이어가기' }).click();
  await page.getByRole('tab', { name: '대화형 개발', exact: true, selected: true }).waitFor();
  await page.getByLabel('지시 입력').fill('NOTES.md 파일을 새로 만들고 "대화로 다듬음" 한 줄만 적어줘. 다른 파일은 바꾸지 마.');
  await page.getByLabel('지시 입력').press('Enter');
  const status = page.locator('.call-status');
  await status.waitFor({ timeout: 60_000 });
  report.callStatus = [];
  for (let i = 0; i < 240 && (await status.count()) > 0; i++) {
    report.callStatus.push(await status.textContent().catch(() => ''));
    if (i === 3) await page.screenshot({ path: '.nexus/roadmap-progress.png', fullPage: true });
    await page.waitForTimeout(500);
  }
  await page.locator('.run-status.rs-idle').waitFor({ timeout: 300_000 });
  assert(report.callStatus.some((t) => /1\/12회차/.test(t)), report.callStatus.join(' | '));
  assert(report.callStatus.some((t) => /수신/.test(t)), `받는 양이 보여야 한다: ${report.callStatus.join(' | ')}`);
  const readme = await api(`/api/runs/${runId}/file?path=NOTES.md`);
  assert(readme.body?.content?.includes('대화로 다듬음'), JSON.stringify(readme.body).slice(0, 400));
  const listed = (await api('/api/runs')).body.runs.find((r) => r.id === runId);
  assert.equal(listed.kind, 'chat');
  await page.screenshot({ path: '.nexus/roadmap-continued.png', fullPage: true });

  // 메모리 탭: 모든 프로젝트의 메모와 저장소 메모를 나눠 보여 준다(엔진이 남긴 것이 있을 때만 제목이 생긴다).
  await page.getByRole('tab', { name: '메모리', exact: true }).click();
  await page.locator('.panel-scroll h4, .panel-scroll .empty').first().waitFor();

  assert.deepEqual(errors, []);
  await writeFile('.nexus/roadmap-verification.json', JSON.stringify({ runtime, ...report }, null, 2));
  console.log(`PASS: roadmap (${runtime}); approval files and rework diff, tab badge, restore and resume, zip and folder export, pin/filter/cleanup, stats, engine check, AC numbering, brief file, AI draft (${report.draftAcceptance} ACs), SOP continued as chat with live progress; no browser errors.`);
} finally {
  await browser?.close();
  server.kill();
}
