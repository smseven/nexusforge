// Browser acceptance test for the project brief screen ("프로젝트 설정"). No AI engine is called:
// it checks that templates fill the form, edits survive template changes, the brief becomes the SOP goal,
// the matching harness preset is applied, and the brief is restored next time. Host execution requires --host.
// Install browser test tooling separately: npm install --prefix .nexus/browser-check --no-save playwright
import assert from 'node:assert/strict';
import { cp, mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { execFileSync, spawn } from 'node:child_process';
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

// 폴더 고르는 창에서 둘러볼 폴더: 커밋이 있는 git 저장소 하나, 평범한 폴더 하나, 숨김 폴더와 파일 하나씩.
const pickerRoot = join(fixture, 'picker');
await mkdir(join(pickerRoot, 'my-repo'), { recursive: true });
await mkdir(join(pickerRoot, 'plain', 'inner'), { recursive: true });
await mkdir(join(pickerRoot, '.hidden'), { recursive: true });
await writeFile(join(pickerRoot, 'note.txt'), 'not a folder\n');
await writeFile(join(pickerRoot, 'my-repo', 'README.md'), '# picked\n');
const gitIn = (...args) => execFileSync('git', ['-C', join(pickerRoot, 'my-repo'), ...args], { stdio: 'ignore' });
execFileSync('git', ['init', '-q', '-b', 'main', join(pickerRoot, 'my-repo')], { stdio: 'ignore' });
gitIn('config', 'user.name', 'NexusForge Fixture');
gitIn('config', 'user.email', 'fixture@example.invalid');
gitIn('config', 'commit.gpgsign', 'false');
gitIn('add', '-A');
gitIn('commit', '-q', '-m', 'first');

/** 서버를 띄우고 응답할 때까지 기다린다. 다시 시작해도 같은 데이터 폴더를 쓴다. */
async function startServer() {
  const child = spawn(resolve('target/debug/nexusforge.exe'), [], { windowsHide: true,
    env: { ...process.env, NEXUS_ROOT: fixture, NEXUS_DATA: join(fixture, 'data'), NEXUS_STUDIO: resolve('studio/out'), PORT: '4780', NEXUS_PACE_MS: '0' },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  child.stdout.on('data', (data) => process.stdout.write(data));
  child.stderr.on('data', (data) => process.stderr.write(data));
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch('http://127.0.0.1:4780/api/bootstrap')).ok) return child; } catch {}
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

let server = await startServer();
let browser;
try {
  const boot = await (await fetch('http://127.0.0.1:4780/api/bootstrap')).json();
  const kinds = (kind) => boot.briefTemplates.filter((t) => t.kind === kind);
  assert(kinds('industry').length >= 5 && kinds('architecture').length >= 4 && kinds('language').length >= 5);
  // 너무 긴 브리프는 서버가 거절한다.
  const long = await fetch('http://127.0.0.1:4780/api/runs', { method: 'POST', headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ sopId: 'fullstack-feature', goal: '가'.repeat(20_001) }) });
  assert.equal(long.status, 400);

  browser = await chromium.launch({ headless: true, executablePath: 'C:/Program Files/Google/Chrome/Application/chrome.exe' });
  // 탭을 하나 더 열어야 하므로 컨텍스트를 직접 만든다(같은 컨텍스트의 탭끼리는 브라우저 저장소를 함께 쓴다).
  const context = await browser.newContext({ viewport: { width: 1600, height: 1000 } });
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  // 흔한 노트북 폭에서도 화면이 옆으로 넘치지 않고, 실행 버튼이 화면 안에 있다.
  const narrow = await browser.newPage({ viewport: { width: 1366, height: 768 } });
  await narrow.goto('http://127.0.0.1:4780');
  for (const mode of ['대화형 개발', 'SOP 실행']) {
    await narrow.getByRole('tab', { name: mode, exact: true }).click();
    const fit = await narrow.evaluate(() => ({
      page: document.documentElement.scrollWidth <= innerWidth,
      controls: [...document.querySelectorAll('.topbar button, .topbar input, .topbar select')]
        .every((el) => el.getBoundingClientRect().left >= 0 && el.getBoundingClientRect().right <= innerWidth),
    }));
    assert.deepEqual(fit, { page: true, controls: true }, `${mode} 화면이 1366 폭에 들어가야 한다`);
  }
  await narrow.close();

  await page.goto('http://127.0.0.1:4780');
  await page.getByRole('tab', { name: 'SOP 실행', exact: true }).click();
  await page.getByLabel('SOP 선택').selectOption('fullstack-feature');
  await page.getByLabel('SOP AI 엔진 선택').selectOption('');

  const dialog = page.getByRole('dialog', { name: '프로젝트 설정' });
  const field = (name) => dialog.getByLabel(name, { exact: true });
  const pickIn = (group, name) => dialog.getByRole('group', { name: group, exact: true }).getByRole('button', { name });
  // 저장소 경로를 적으면 시작 전에 확인하고, 스택에 맞는 하네스를 한 번에 적용할 수 있다(이 저장소 자신은 Rust).
  await page.getByLabel('기존 저장소 경로').fill(resolve('.'));
  const repoBadge = page.locator('.badge-repo', { hasText: '저장소 확인됨' });
  await repoBadge.waitFor();
  assert((await repoBadge.textContent()).includes('rust'));
  await repoBadge.getByRole('button', { name: '맞는 하네스 적용' }).click();
  await page.locator('.harness-btn.is-applied', { hasText: '저장소 감지' }).waitFor();
  await page.getByLabel('기존 저장소 경로').fill('');
  await repoBadge.waitFor({ state: 'detached' });

  // 폴더 고르는 창: 경로를 외워 적지 않아도 폴더를 따라 들어가 저장소를 고를 수 있다.
  const picker = page.getByRole('dialog', { name: '저장소 폴더 고르기' });
  const folderRow = (name) => picker.getByRole('list', { name: '하위 폴더' }).locator('li', { hasText: name });
  await page.getByRole('button', { name: '저장소 폴더 찾아보기' }).click();
  await picker.waitFor();
  await picker.getByLabel('폴더 경로').fill(pickerRoot);
  await picker.getByLabel('폴더 경로').press('Enter');
  await folderRow('my-repo').waitFor();
  assert((await folderRow('my-repo').textContent()).includes('git 저장소'));
  await page.waitForTimeout(400); // 대화상자가 나타나는 움직임이 끝난 뒤에 찍는다
  await page.screenshot({ path: '.nexus/folder-picker.png', fullPage: true });
  assert(!(await folderRow('plain').textContent()).includes('git 저장소'));
  assert.equal(await picker.locator('.folder-list li').count(), 2, '숨김 폴더와 파일은 목록에 없다');
  // 저장소가 아닌 폴더에 들어가면 저장소로 쓸 수 없다고 알려 주고, 상위 폴더로 돌아올 수 있다.
  await folderRow('plain').getByRole('button').first().click();
  await folderRow('inner').waitFor();
  await picker.locator('.msg-warn', { hasText: 'git 저장소의 최상위가 아닙니다' }).waitFor();
  assert.equal(await picker.getByLabel('폴더 경로').inputValue(), join(pickerRoot, 'plain'));
  await picker.getByRole('button', { name: '↑ 상위 폴더' }).click();
  await folderRow('my-repo').waitFor();
  // 없는 경로를 적으면 이유를 알려 주고 보던 목록은 그대로 둔다.
  await picker.getByLabel('폴더 경로').fill(join(pickerRoot, 'nowhere'));
  await picker.getByLabel('폴더 경로').press('Enter');
  await picker.locator('.msg-bad', { hasText: '찾을 수 없습니다' }).waitFor();
  await folderRow('my-repo').getByRole('button', { name: 'my-repo 선택' }).click();
  await picker.waitFor({ state: 'detached' });
  assert.equal(await page.getByLabel('기존 저장소 경로').inputValue(), join(pickerRoot, 'my-repo'));
  await page.locator('.badge-repo', { hasText: '저장소 확인됨' }).waitFor();
  await page.getByLabel('기존 저장소 경로').fill('');

  // 참조 문서 폴더: 저장소 칸 옆에서 고르고, 시작하기 전에 몇 개를 어떻게 참조하는지 알려 준다. 브리프와 따로 기억한다.
  const refDocs = join(fixture, '참조 문서');
  await mkdir(join(refDocs, '항상'), { recursive: true });
  await writeFile(join(refDocs, '항상', '규칙.md'), '# 규칙\n함수 이름은 nf_ 로 시작한다\n');
  await writeFile(join(refDocs, '명세.md'), '# 명세\n');
  await writeFile(join(refDocs, '백업.zip'), Buffer.from([0x50, 0x4b, 3, 4, 0, 0, 0xff, 0xfe, 0, 1]));
  // 암호를 건 Office 문서는 zip 이 아니라 EncryptedPackage 를 담은 OLE 파일이다.
  await writeFile(join(refDocs, '잠긴.xlsx'), Buffer.concat([Buffer.from([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]), Buffer.alloc(600), Buffer.from('EncryptedPackage', 'utf16le')]));
  const refPicker = page.getByRole('dialog', { name: '참조 문서 폴더 고르기' });
  await page.getByRole('button', { name: '참조 문서 폴더 찾아보기' }).click();
  // 처음 여는 폴더의 목록이 뜬 뒤에 경로를 적는다. 먼저 적으면 늦게 온 첫 목록이 덮어쓴다.
  await refPicker.locator('.folder-list li').first().waitFor();
  await refPicker.getByLabel('폴더 경로').fill(refDocs);
  await refPicker.getByLabel('폴더 경로').press('Enter');
  await refPicker.locator('.folder-list li', { hasText: '항상' }).waitFor();
  await refPicker.getByRole('button', { name: '이 폴더 선택', exact: true }).click();
  await refPicker.waitFor({ state: 'detached' });
  assert.equal(await page.getByLabel('참조 문서 폴더', { exact: true }).inputValue(), refDocs);
  // AI 엔진 없이 도는 SOP 는 문서를 참조하지 않는다고 알려 주고, 엔진을 쓰는 대화에서는 숫자를 보여 준다.
  await page.locator('.badge-repo', { hasText: '시뮬레이션에서는 참조 문서를 쓰지 않습니다' }).waitFor();
  await page.getByRole('tab', { name: '대화형 개발', exact: true }).click();
  await page.locator('.badge-reference', { hasText: /항상 참조 1개\(\d+자\) · 필요 시 참조 1개 · 제외 2개/ }).waitFor();
  // 엔진을 고르면 그 엔진의 모델 목록이 따라 바뀐다. 고른 모델은 엔진을 바꾸면 기본 모델로 돌아간다.
  const modelPick = page.getByLabel('AI 모델 선택', { exact: true });
  const optionTexts = () => modelPick.locator('option').allTextContents();
  await page.getByLabel('AI 엔진 선택', { exact: true }).selectOption('claude');
  let options = await optionTexts();
  assert.equal(options[0], '기본 모델');
  assert(options.length >= 6 && options.length <= 8 && options.includes('Opus 5.5'), options.join(','));
  await modelPick.selectOption('claude-opus-5-5');
  await page.getByLabel('AI 엔진 선택', { exact: true }).selectOption('codex');
  options = await optionTexts();
  assert.equal(await modelPick.inputValue(), '', '엔진을 바꾸면 모델 선택이 비워진다');
  assert(options.length >= 6 && options.length <= 8 && options.includes('GPT-6.2 Sol') && !options.includes('Opus 5.5'), options.join(','));
  await page.getByLabel('AI 엔진 선택', { exact: true }).selectOption('claude');
  const badModel = await fetch('http://127.0.0.1:4780/api/chat', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ engine: 'claude', model: 'gpt-6.2-sol; calc' }) });
  assert.equal(badModel.status, 400, '목록에 없는 모델로는 대화를 만들지 않는다');
  await page.locator('.reference-skipped summary').click();
  assert((await page.locator('.reference-skipped li').first().textContent()).includes('백업.zip'));
  assert((await page.locator('.reference-skipped li').first().textContent()).includes('읽을 수 없는 형식'));
  assert((await page.locator('.reference-skipped li', { hasText: '잠긴.xlsx' }).textContent()).includes('암호가 걸린 문서'));
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true, '참조 칸이 있어도 가로로 넘치지 않는다');
  assert.equal(await page.evaluate(() => localStorage.getItem('nexusforge.reference')), refDocs);
  // 없는 폴더를 적으면 이유를 알려 준다.
  await page.getByLabel('참조 문서 폴더', { exact: true }).fill(join(refDocs, '없음'));
  await page.locator('.badge-repo.is-bad', { hasText: '참조 문서 폴더를 쓸 수 없습니다' }).waitFor();
  // 쓸 수 없는 폴더로는 대화를 시작하지 못한다: 입력 칸이 막히고 이유를 알려 준다.
  assert.match(await page.getByPlaceholder(/참조 문서 폴더를 확인하세요/).getAttribute('placeholder'), /참조 문서 폴더를 확인하세요/);
  assert.equal(await page.getByPlaceholder(/참조 문서 폴더를 확인하세요/).isDisabled(), true);
  const refCheck = await (await fetch('http://127.0.0.1:4780/api/reference/check', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ path: refDocs }) })).json();
  assert.deepEqual([refCheck.always, refCheck.onDemand, refCheck.skipped], [1, 1, [{ path: '백업.zip', reason: 'format' }, { path: '잠긴.xlsx', reason: 'encrypted' }]]);
  await page.getByLabel('참조 문서 폴더', { exact: true }).fill('');
  assert.equal(await page.evaluate(() => localStorage.getItem('nexusforge.reference')), null);
  await page.getByRole('tab', { name: 'SOP 실행', exact: true }).click();

  // 하네스 생성기에서도 폴더를 골라 스택을 감지한다. 겹쳐 열린 창은 Esc 로 위의 것만 닫힌다.
  const generator = page.getByRole('dialog', { name: '하네스 생성기' });
  const projectPicker = page.getByRole('dialog', { name: '프로젝트 폴더 고르기' });
  await page.getByRole('button', { name: /^하네스 생성기/ }).click();
  await generator.getByRole('button', { name: '프로젝트 폴더 찾아보기' }).click();
  await projectPicker.waitFor();
  await page.keyboard.press('Escape');
  await projectPicker.waitFor({ state: 'detached' });
  assert(await generator.isVisible(), 'Esc 는 위에 열린 창만 닫는다');
  await generator.getByRole('button', { name: '프로젝트 폴더 찾아보기' }).click();
  await projectPicker.getByLabel('폴더 경로').fill(resolve('.'));
  await projectPicker.getByLabel('폴더 경로').press('Enter');
  await projectPicker.locator('.folder-list li', { hasText: 'crates' }).waitFor();
  await projectPicker.getByRole('button', { name: '이 폴더 선택', exact: true }).click();
  await projectPicker.waitFor({ state: 'detached' });
  await generator.locator('.msg-ok', { hasText: 'rust' }).waitFor();
  await page.keyboard.press('Escape');
  await generator.waitFor({ state: 'detached' });

  await page.getByRole('button', { name: /^프로젝트 설정/ }).click();
  await dialog.waitFor();
  // Esc 로 닫을 수 있다.
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'detached' });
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
  await pickIn('언어 · 프레임워크', /^Rust cargo/).click();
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

  // 새로 고쳐도 진행 중이던 실행으로 돌아온다: 같은 기록, 같은 목표, 같은 하네스.
  await page.reload();
  await page.locator('.tl-row', { hasText: '동네 빵집 온라인 주문 MVP' }).first().waitFor();
  assert.equal(await page.getByLabel('목표', { exact: true }).inputValue(), '동네 빵집 온라인 주문 MVP');
  await page.locator('.harness-btn.is-applied', { hasText: 'Node.js' }).waitFor();
  assert.equal(await page.getByLabel('SOP 선택').inputValue(), 'fullstack-feature');

  // 지난 실행 목록: 지금 보는 실행이 맨 위에 "이어서 가능"으로 나온다.
  const history = page.getByRole('dialog', { name: '지난 실행' });
  const rows = history.locator('.history-list li');
  await page.getByRole('button', { name: '지난 실행', exact: true }).click();
  await rows.first().waitFor();
  assert.equal(await rows.count(), 1);
  assert((await rows.first().textContent()).includes('동네 빵집 온라인 주문 MVP') && (await rows.first().textContent()).includes('이어서 가능'));
  assert(await rows.first().getByRole('button', { name: /열기$/ }).isDisabled(), '지금 열려 있는 실행은 다시 열 필요가 없다');
  await page.keyboard.press('Escape');
  await history.waitFor({ state: 'detached' });

  // 서버를 다시 시작해도 실행은 이어진다. 새로 고치면 같은 실행이 "멈춤"으로 열리고(실행 설정 스냅샷으로 되살린다),
  // 승인 대기는 사라졌다가 재개하면 다시 요청된다. 꺼져 있던 시간은 경과 시간에 들어가지 않는다.
  const api = (path, body) => fetch(`http://127.0.0.1:4780${path}`, body === undefined ? undefined : { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  const oldRunId = (await (await api('/api/runs')).json()).runs[0].id;
  const before = await (await api(`/api/runs/${oldRunId}/config`)).json();
  assert.match(before.hash, /^[0-9a-f]{12}$/, '실행 설정의 버전 식별자');
  assert.equal(before.kind, 'sop');
  assert.equal(before.engine, null, '시뮬레이션 에이전트');
  assert.equal(before.harnessName, 'generated');
  await stopServer(server);
  server = await startServer();
  const listed = (await (await api('/api/runs')).json()).runs[0];
  assert.equal(listed.live, true, '스냅샷이 있는 실행은 서버를 다시 시작해도 이어서 쓸 수 있다');
  assert.equal(listed.status, 'stopped', '끝나지 못한 실행은 목록에 멈춤으로 나온다');
  await page.reload();
  await page.locator('.tl-row', { hasText: '동네 빵집 온라인 주문 MVP' }).first().waitFor();
  await page.getByRole('button', { name: '재개', exact: true }).waitFor();
  assert.equal(await page.locator('.badge-archived').count(), 0, '읽기 전용이 아니다');
  assert.equal(await page.locator('.approval').count(), 0, '멈춘 실행에는 승인 버튼이 없다');
  assert.equal(await page.getByRole('timer').textContent(), await (async () => { await page.waitForTimeout(1200); return page.getByRole('timer').textContent(); })(), '멈춘 실행의 경과 시간은 흐르지 않는다');
  // 하네스 탭은 그 실행을 시작할 때 고정한 하네스와 설정 버전을 보여 준다.
  await page.locator('nav.tabs button', { hasText: '하네스' }).click();
  await page.getByText(`설정 버전 ${before.hash}`).waitFor();
  const after = await (await api(`/api/runs/${oldRunId}/config`)).json();
  assert.deepEqual(after, before, '다시 시작한 뒤에도 같은 설정이다');
  await page.screenshot({ path: '.nexus/restart-stopped.png', fullPage: true });
  await page.locator('nav.tabs button', { hasText: '타임라인' }).click();
  // 재개하면 끝내지 못한 단계부터 이어 가고, 승인을 다시 요청한다(건너뛰지 않는다).
  await page.getByRole('button', { name: '재개', exact: true }).click();
  await page.locator('.approval').waitFor({ timeout: 60_000 });
  // 기록에는 꺼지기 전 마지막 기록의 시각으로 `run.stopped` 가 남고, 그 뒤에 `run.resumed` 가 이어진다.
  const logged = (await readFile(join(fixture, 'data', 'runs', oldRunId, 'audit.jsonl'), 'utf8')).trim().split('\n').map((line) => JSON.parse(line));
  const stoppedAt = logged.findIndex((e) => e.type === 'run.stopped');
  assert(stoppedAt > 0 && logged[stoppedAt].ts === logged[stoppedAt - 1].ts, '꺼져 있던 시간은 실행 시간에 들어가지 않는다');
  assert.equal(logged[stoppedAt + 1].type, 'run.resumed');
  assert.equal(logged.filter((e) => e.type === 'approval.requested').length, 2, '재개하면 승인을 다시 요청한다');
  await page.screenshot({ path: '.nexus/restart-resumed.png', fullPage: true });
  assert.equal((await api('/api/runs/0123456789ab/files')).status, 404);
  assert.equal((await api('/api/runs/..%2F..%2Fharness/files')).status, 404);
  assert.equal((await api('/api/runs/0123456789ab/config')).status, 404);
  // 승인 대기 중인 실행을 멈춘 뒤 새 실행을 시작한다.
  await page.getByRole('button', { name: '중단', exact: true }).click();
  await page.getByRole('button', { name: '재개', exact: true }).waitFor();

  // 새 실행을 시작한 뒤에도, 목록에서 앞선 실행을 다시 열 수 있다.
  await page.getByRole('button', { name: '새로 실행', exact: true }).click();
  await page.locator('.approval').waitFor({ timeout: 60_000 });
  // 스냅샷이 없는 실행(이 기능이 생기기 전에 만든 실행)은 서버를 다시 시작하면 읽기 전용으로만 열린다.
  await stopServer(server);
  await rm(join(fixture, 'data', 'runs', oldRunId, 'run.json'));
  server = await startServer();
  await page.reload();
  await page.getByRole('button', { name: '재개', exact: true }).waitFor();
  await page.getByRole('button', { name: '지난 실행', exact: true }).click();
  await rows.nth(1).waitFor();
  assert.equal(await rows.count(), 2);
  assert((await rows.nth(0).textContent()).includes('이어서 가능'));
  assert((await rows.nth(1).textContent()).includes('읽기 전용'));
  await page.waitForTimeout(400); // 대화상자가 나타나는 움직임이 끝난 뒤에 찍는다
  await page.screenshot({ path: '.nexus/history-list.png', fullPage: true });
  await rows.nth(1).getByRole('button', { name: /열기$/ }).click();
  await history.waitFor({ state: 'detached' });
  await page.locator('.badge-archived').waitFor();
  await page.locator('.tl-row', { hasText: '동네 빵집 온라인 주문 MVP' }).first().waitFor();
  // 읽기 전용 실행은 진행 중인 것처럼 보이지 않는다: 활성 단계가 없고, 재개할 수 없고, 목표 칸에는 목표의 첫 줄만 나온다.
  assert.equal(await page.locator('.stepper li.st-active').count(), 0);
  assert.equal(await page.getByRole('button', { name: '재개', exact: true }).count(), 0);
  assert.equal(await page.getByLabel('목표', { exact: true }).inputValue(), '동네 빵집 온라인 주문 MVP');
  // 읽기 전용 실행을 재개하려 하면 서버도 거절하고, 고정한 설정도 없다.
  assert.equal((await api(`/api/runs/${oldRunId}/resume`, {})).status, 400);
  assert.equal((await api(`/api/runs/${oldRunId}/config`)).status, 404);
  await page.screenshot({ path: '.nexus/history-opened.png', fullPage: true });
  // 다시 목록을 열어 새 실행으로 돌아간다.
  await page.getByRole('button', { name: '지난 실행', exact: true }).click();
  await rows.nth(0).getByRole('button', { name: /열기$/ }).click();
  await page.locator('.badge-archived').waitFor({ state: 'detached' });

  // 새 탭에서 열면 새로 시작하되, 프로젝트 설정은 지난번에 적용한 내용을 불러온다.
  const fresh = await context.newPage();
  fresh.on('pageerror', (error) => errors.push(error.message));
  await fresh.goto('http://127.0.0.1:4780');
  await fresh.getByRole('button', { name: /^프로젝트 설정/ }).click();
  const again = fresh.getByRole('dialog', { name: '프로젝트 설정' });
  await again.waitFor();
  assert((await again.locator('.brief-restored').textContent()).includes('불러왔습니다'));
  assert.equal(await again.getByLabel('한 줄 요약', { exact: true }).inputValue(), '동네 빵집 온라인 주문 MVP');
  assert(await again.getByRole('group', { name: '업종', exact: true }).getByRole('button', { name: /커머스/ }).getAttribute('aria-pressed') === 'true');
  assert.deepEqual(errors, []);
  console.log(`PASS: project brief (${runtime}); fits 1366px, repo check suggests a harness, folder picker browses and picks a repository, Esc closes only the top dialog, templates fill the form, manual edits survive, brief becomes the goal with the matching harness, reload returns to the run, a run survives a server restart (stopped, same pinned settings, resume asks for approval again), runs without a snapshot reopen read-only, draft is restored; no browser errors.`);
} finally {
  await browser?.close();
  server.kill();
}
