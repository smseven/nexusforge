// Real browser + subscribed CLI acceptance test for chat attachments.
// An image, a text file and a PDF are attached by file picker, clipboard paste and drag-and-drop; the agent must
// answer from all three. Host execution requires --host.
// Install browser test tooling separately: npm install --prefix .nexus/browser-check --no-save playwright
import assert from 'node:assert/strict';
import { cp, mkdir, rm, writeFile } from 'node:fs/promises';
import { spawn } from 'node:child_process';
import { deflateSync } from 'node:zlib';
import { resolve, delimiter, join } from 'node:path';
import { homedir } from 'node:os';
import { chromium } from '../.nexus/browser-check/node_modules/playwright/index.mjs';

const fixture = resolve('.nexus/attach-fixture');
const inputs = join(fixture, 'inputs');
const runtime = process.argv.includes('--host') ? 'host' : 'docker';
const base = 'http://127.0.0.1:4782';

/** 한 가지 색으로 채운 PNG */
function png(width, height, [r, g, b]) {
  const table = Array.from({ length: 256 }, (_, n) => {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    return c >>> 0;
  });
  const crc = (buf) => {
    let c = 0xffffffff;
    for (const byte of buf) c = table[(c ^ byte) & 0xff] ^ (c >>> 8);
    return (c ^ 0xffffffff) >>> 0;
  };
  const chunk = (type, data) => {
    const len = Buffer.alloc(4);
    len.writeUInt32BE(data.length);
    const body = Buffer.concat([Buffer.from(type), data]);
    const sum = Buffer.alloc(4);
    sum.writeUInt32BE(crc(body));
    return Buffer.concat([len, body, sum]);
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr.set([8, 2, 0, 0, 0], 8);
  const row = Buffer.concat([Buffer.from([0]), Buffer.from(Array.from({ length: width }, () => [r, g, b]).flat())]);
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', ihdr),
    chunk('IDAT', deflateSync(Buffer.concat(Array.from({ length: height }, () => row)))), chunk('IEND', Buffer.alloc(0))]);
}

/** 한 문장이 적힌 한 쪽짜리 PDF */
function pdf(text) {
  const stream = `BT /F1 24 Tf 72 720 Td (${text}) Tj ET`;
  const objects = [
    '<< /Type /Catalog /Pages 2 0 R >>',
    '<< /Type /Pages /Kids [3 0 R] /Count 1 >>',
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>',
    `<< /Length ${stream.length} >>\nstream\n${stream}\nendstream`,
    '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>',
  ];
  let body = '%PDF-1.4\n';
  const offsets = [];
  objects.forEach((obj, i) => {
    offsets.push(body.length);
    body += `${i + 1} 0 obj\n${obj}\nendobj\n`;
  });
  const xref = body.length;
  body += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`;
  for (const off of offsets) body += `${String(off).padStart(10, '0')} 00000 n \n`;
  body += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return Buffer.from(body, 'latin1');
}

await rm(fixture, { recursive: true, force: true });
await mkdir(inputs, { recursive: true });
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
const red = png(96, 96, [220, 30, 30]);
const blue = png(96, 96, [30, 60, 220]);
await writeFile(join(inputs, 'red.png'), red);
await writeFile(join(inputs, 'notes.txt'), 'Project notes\nThe project codename is Heron-42.\n');
await writeFile(join(inputs, 'spec.pdf'), pdf('The release date is March 9.'));
await writeFile(join(inputs, 'app.zip'), Buffer.from([0x50, 0x4b, 3, 4, 0, 0, 0, 0, 1, 2, 3]));

const serverEnv = { ...process.env, PATH: join(homedir(), '.local', 'bin') + delimiter + process.env.PATH,
  NEXUS_ROOT: fixture, NEXUS_DATA: join(fixture, 'data'), NEXUS_STUDIO: resolve('studio/out'), PORT: '4782', NEXUS_PACE_MS: '0' };
delete serverEnv.CLAUDECODE;
const server = spawn(resolve('target/debug/nexusforge.exe'), [], { windowsHide: true, env: serverEnv, stdio: ['ignore', 'pipe', 'pipe'] });
server.stdout.on('data', (data) => process.stdout.write(data));
server.stderr.on('data', (data) => process.stderr.write(data));

let browser;
try {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${base}/api/bootstrap`)).ok) break; } catch {}
    await new Promise((done) => setTimeout(done, 100));
  }
  const boot = await (await fetch(`${base}/api/bootstrap`)).json();
  assert.deepEqual(boot.engines.find((e) => e.id === 'claude').attachments, ['image', 'pdf']);
  assert.deepEqual(boot.engines.find((e) => e.id === 'codex').attachments, [], '자료를 넘기는 방법이 없는 엔진은 글만 받는다');
  const sandbox = await (await fetch(`${base}/api/sandbox/status`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}' })).json();
  assert(sandbox.ready, sandbox.detail);

  browser = await chromium.launch({ headless: true, executablePath: 'C:/Program Files/Google/Chrome/Application/chrome.exe' });
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(base);
  await page.getByRole('tab', { name: '대화형 개발', exact: true }).click();
  const picker = page.getByLabel('자료 파일');
  const pending = page.getByRole('list', { name: '붙인 자료' }).locator('li');
  const problem = page.locator('.composer-error');

  // 글만 받는 엔진에서는 이미지를 붙이려 할 때 바로 알려 준다. 글 파일은 붙일 수 있다.
  await page.getByLabel('AI 엔진 선택', { exact: true }).selectOption('codex');
  await picker.setInputFiles([join(inputs, 'red.png'), join(inputs, 'notes.txt')]);
  await problem.waitFor();
  assert((await problem.textContent()).includes('red.png') && (await problem.textContent()).includes('이미지를 받을 수 없습니다'));
  assert.equal(await pending.count(), 1, '글 파일만 붙는다');
  await pending.first().getByRole('button', { name: /빼기$/ }).click();
  assert.equal(await pending.count(), 0);

  await page.getByLabel('AI 엔진 선택', { exact: true }).selectOption('claude');
  // 1) 파일 고르기: 이미지와 글 파일은 붙고, 읽을 수 없는 형식은 붙이는 순간 이유를 알려 준다.
  await picker.setInputFiles([join(inputs, 'red.png'), join(inputs, 'notes.txt'), join(inputs, 'app.zip')]);
  await problem.waitFor();
  assert((await problem.textContent()).includes('app.zip') && (await problem.textContent()).includes('읽을 수 없는 형식'));
  assert.equal(await pending.count(), 2);
  assert.equal(await pending.locator('img').count(), 1, '이미지는 미리보기로 보인다');
  // 2) 클립보드 붙여 넣기: 화면 캡처처럼 클립보드에 든 이미지를 붙인다.
  await page.getByLabel('지시 입력').evaluate((box, bytes) => {
    const data = new DataTransfer();
    data.items.add(new File([new Uint8Array(bytes)], 'image.png', { type: 'image/png' }));
    box.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }));
  }, [...blue]);
  await page.waitForFunction(() => document.querySelectorAll('.composer-files li').length === 3);
  assert((await pending.nth(2).getAttribute('title')).startsWith('붙여넣은 이미지'), '붙여 넣은 이미지는 구분되는 이름을 받는다');
  // 붙인 것을 하나 뺄 수 있다.
  await pending.nth(2).getByRole('button', { name: /빼기$/ }).click();
  assert.equal(await pending.count(), 2);
  // 3) 끌어다 놓기: PDF 를 대화창에 놓는다.
  const dropped = await page.evaluateHandle((bytes) => {
    const data = new DataTransfer();
    data.items.add(new File([new Uint8Array(bytes)], 'spec.pdf', { type: 'application/pdf' }));
    return data;
  }, [...pdf('The release date is March 9.')]);
  await page.dispatchEvent('.chat', 'dragover', { dataTransfer: dropped });
  await page.locator('.chat-drop').waitFor();
  await page.dispatchEvent('.chat', 'drop', { dataTransfer: dropped });
  await page.waitForFunction(() => document.querySelectorAll('.composer-files li').length === 3);
  await page.screenshot({ path: '.nexus/attach-composer.png', fullPage: true });

  // 세 자료에서 각각 하나씩 답해야 한다.
  await page.getByLabel('지시 입력').fill('Answer in one short English sentence and do not create or run anything: what single color fills the attached image, what is the project codename in notes.txt, and what release date does the PDF give?');
  await page.getByRole('button', { name: '보내기', exact: true }).click();
  await page.getByRole('button', { name: '중단', exact: true }).waitFor();
  // 서버가 받으면 붙여 둔 자료와 적은 글이 비워진다.
  await page.waitForFunction(() => document.querySelectorAll('.composer-files li').length === 0);
  assert.equal(await page.getByLabel('지시 입력').inputValue(), '');
  await page.getByRole('button', { name: '보내기', exact: true }).waitFor({ timeout: 300_000 });
  assert.equal(await page.locator('.bubble-error').count(), 0);
  const answer = (await page.locator('.bubble-agent').allTextContents()).join(' ');
  assert(/red/i.test(answer), `이미지의 색을 답해야 한다: ${answer}`);
  assert(answer.includes('Heron-42'), `글 파일의 내용을 답해야 한다: ${answer}`);
  assert(/March 9|9 March|3월 9일/.test(answer), `PDF 의 내용을 답해야 한다: ${answer}`);

  // 보낸 말풍선에 이미지는 썸네일로, 나머지는 파일로 보인다. 내용은 서버가 내준다.
  const bubble = page.locator('.bubble-user').first();
  const thumb = bubble.locator('.bubble-files img');
  await thumb.waitFor();
  assert(await thumb.evaluate((img) => img.complete && img.naturalWidth === 96), '썸네일이 실제 이미지로 그려진다');
  assert.deepEqual(await bubble.locator('.file-chip span').allTextContents(), ['notes.txt', 'spec.pdf']);
  const runId = new URL(await thumb.getAttribute('src'), base).pathname.split('/')[3];
  const note = await fetch(`${base}/api/runs/${runId}/attachment?name=notes.txt`);
  assert.equal(note.headers.get('content-type'), 'text/plain; charset=utf-8');
  assert.equal(note.headers.get('x-content-type-options'), 'nosniff');
  assert((await note.text()).includes('Heron-42'));
  assert.equal((await fetch(`${base}/api/runs/${runId}/attachment?name=spec.pdf`)).headers.get('content-type'), 'application/pdf');
  // 보관한 이름이 아니면 내주지 않는다.
  for (const name of ['../audit.jsonl', '..%2F..%2Fharness.toml', 'nope.png']) {
    assert.equal((await fetch(`${base}/api/runs/${runId}/attachment?name=${name}`)).status, 404, name);
  }
  // 자료는 작업 폴더에 들어가지 않는다.
  const { files } = await (await fetch(`${base}/api/runs/${runId}/files`)).json();
  assert(!files.some((f) => /red\.png|notes\.txt|spec\.pdf/.test(f.path)), JSON.stringify(files));
  // 읽을 수 없는 형식은 서버도 거절한다.
  const zip = await fetch(`${base}/api/chat/${runId}/messages`, { method: 'POST', headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ text: 'x', attachments: [{ name: 'app.zip', data: Buffer.from([0x50, 0x4b, 3, 4, 0, 0]).toString('base64') }] }) });
  assert.equal(zip.status, 400);
  await page.screenshot({ path: '.nexus/attach-answered.png', fullPage: true });

  // 다음 지시에서도 앞서 붙인 자료를 계속 참조한다.
  await page.getByLabel('지시 입력').fill('Without creating anything, repeat only the project codename from the notes I attached earlier.');
  await page.getByRole('button', { name: '보내기', exact: true }).click();
  await page.getByRole('button', { name: '중단', exact: true }).waitFor();
  await page.getByRole('button', { name: '보내기', exact: true }).waitFor({ timeout: 300_000 });
  assert((await page.locator('.bubble-agent').last().textContent()).includes('Heron-42'));

  // 새로 고쳐도 보낸 자료가 그대로 보인다.
  await page.reload();
  await page.locator('.bubble-user .bubble-files img').first().waitFor();
  assert(await page.locator('.bubble-user .bubble-files img').first().evaluate((img) => img.complete || new Promise((done) => (img.onload = () => done(true)))));
  assert.equal(await page.locator('.bubble-user .file-chip').count(), 2);
  assert.deepEqual(errors, []);
  console.log(`PASS: chat attachments (${runtime}); file picker, clipboard paste and drag-and-drop; image, text and PDF all reached the agent; thumbnails served; kept across turns and reload; unsupported files refused; no browser errors.`);
} finally {
  await browser?.close();
  server.kill();
}
