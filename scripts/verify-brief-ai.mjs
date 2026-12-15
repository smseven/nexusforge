// 프로젝트 설정의 "AI 로 나머지 채우기"를 실제 AI 엔진과 브라우저로 확인한다(구독 CLI 사용, 1~2분).
// 한 줄 요약만 적고 버튼을 누르면 PRD·스택·구조·코딩 규칙 칸이 채워지는지, PRD 에 ID 가 붙은 인수 조건이 있는지,
// 직접 고친 칸은 그대로 남는지, 적용하면 브리프가 목표가 되는지 본다. 포트 4791 에 서버를 따로 띄운다.
import assert from 'node:assert/strict';
import { cp, mkdir, rm } from 'node:fs/promises';
import { spawn } from 'node:child_process';
import { join, resolve } from 'node:path';
import { chromium } from '../.nexus/browser-check/node_modules/playwright/index.mjs';

const base = 'http://127.0.0.1:4791';
const engine = process.env.NEXUS_ENGINE ?? 'claude';
const fixture = resolve('.nexus/brief-ai-check');
await rm(fixture, { recursive: true, force: true });
await mkdir(join(fixture, 'data'), { recursive: true });
for (const name of ['sops', 'skills', 'templates', 'engines.toml', 'harness.toml']) await cp(name, join(fixture, name), { recursive: true });

const env = { ...process.env, NEXUS_ROOT: fixture, NEXUS_DATA: join(fixture, 'data'), NEXUS_STUDIO: resolve('studio/out'), PORT: '4791', NEXUS_PACE_MS: '0' };
// Claude Code 안에서 돌려도 claude 엔진이 중첩 실행으로 거절되지 않게 한다.
delete env.CLAUDECODE;
const server = spawn(resolve('target/debug/nexusforge.exe'), [], { windowsHide: true, env, stdio: ['ignore', 'ignore', 'inherit'] });
let browser;
try {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${base}/api/bootstrap`)).ok) break; } catch {}
    await new Promise((r) => setTimeout(r, 100));
  }
  const boot = await (await fetch(`${base}/api/bootstrap`)).json();
  const info = boot.engines.find((e) => e.id === engine);
  assert(info?.available, `'${engine}' CLI 가 필요합니다`);

  browser = await chromium.launch({ headless: true, executablePath: 'C:/Program Files/Google/Chrome/Application/chrome.exe' });
  const page = await browser.newPage({ viewport: { width: 1366, height: 900 } });
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.goto(base);
  await page.getByRole('tab', { name: 'SOP 실행', exact: true }).click();
  await page.getByRole('button', { name: /^프로젝트 설정/ }).click();
  const dialog = page.getByRole('dialog', { name: '프로젝트 설정' });

  const button = dialog.getByRole('button', { name: 'AI 로 나머지 채우기' });
  assert(await button.isDisabled(), '요약을 적기 전에는 누를 수 없다');
  await dialog.getByLabel('한 줄 요약').fill('동네 빵집이 내일 찾아갈 빵을 미리 주문받는 웹 서비스');
  const convention = dialog.getByLabel('Coding convention (코딩 규칙)');
  await convention.fill('- 변수 이름은 영어로 짓는다');
  await dialog.getByLabel('초안을 쓸 AI 엔진').selectOption(engine);
  await button.click();
  await dialog.getByText('AI 가 초안을 썼습니다').waitFor({ timeout: 300_000 });

  const prd = await dialog.getByLabel('PRD (요구사항)').inputValue();
  const stack = await dialog.getByLabel('Design stack (기술 스택)').inputValue();
  const arch = await dialog.getByLabel('Architecture (구조)').inputValue();
  assert(prd.length > 200 && /AC-1\b/.test(prd), `PRD 에 ID 가 붙은 인수 조건이 있어야 한다:\n${prd.slice(0, 300)}`);
  assert(stack.trim() && arch.trim(), '스택과 구조도 채워져야 한다');
  assert(!/^##? /m.test(prd + stack + arch), '항목 안에는 #, ## 제목이 없어야 한다');
  assert.equal(await convention.inputValue(), '- 변수 이름은 영어로 짓는다', '직접 고친 칸은 그대로 남는다');
  await page.screenshot({ path: resolve('.nexus/brief-ai.png') });

  await dialog.getByRole('button', { name: '적용' }).click();
  await dialog.waitFor({ state: 'hidden' });
  const goal = page.getByLabel('목표', { exact: true });
  assert.equal(await goal.inputValue(), '동네 빵집이 내일 찾아갈 빵을 미리 주문받는 웹 서비스');
  // 목표 칸 옆의 AI 버튼: 지금 목표를 한 줄 요약으로 삼아 프로젝트 설정을 열고 곧바로 초안을 받는다.
  await page.locator('button.goal-ai').click();
  await dialog.waitFor();
  assert.equal(await dialog.getByLabel('한 줄 요약').inputValue(), '동네 빵집이 내일 찾아갈 빵을 미리 주문받는 웹 서비스');
  await dialog.getByText('AI 가 초안을 썼습니다').waitFor({ timeout: 300_000 });
  assert.equal(await convention.inputValue(), '- 변수 이름은 영어로 짓는다', '다시 받아도 직접 고친 칸은 그대로다');
  await page.keyboard.press('Escape');
  assert.deepEqual(errors, []);
  const acs = prd.match(/AC-\d+/g)?.length ?? 0;
  console.log(`PASS: AI brief draft (${engine}); one line filled PRD (${prd.length} chars, ${acs} AC ids), stack and architecture, kept the hand-written convention, and the brief became the goal; the AI button beside the goal opened settings and drafted at once; no browser errors.`);
} finally {
  await browser?.close();
  server.kill();
}
