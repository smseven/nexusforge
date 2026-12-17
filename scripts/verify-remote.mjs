// Remote access acceptance test: the official MCP TypeScript SDK client connects to the public port over OAuth
// (dynamic registration, PKCE), a browser does the first login (password change, TOTP enrolment) and consent,
// a real subscribed CLI (NEXUS_ENGINE, default claude) answers one chat instruction, a simulated SOP is approved on
// the approval page, its result is published from the publish page to a temporary bare repository, and a viewer
// token is refused start_sop. Host execution requires --host.
// Install tooling separately: npm install --prefix .nexus/browser-check --no-save playwright @modelcontextprotocol/sdk
// Passwords, tokens, codes and TOTP secrets are never printed or written to the result file.
import assert from 'node:assert/strict';
import { createHmac, randomBytes } from 'node:crypto';
import { cp, mkdir, rm, writeFile } from 'node:fs/promises';
import { execFileSync, spawn } from 'node:child_process';
import { resolve, delimiter, join } from 'node:path';
import { homedir } from 'node:os';
import { chromium } from '../.nexus/browser-check/node_modules/playwright/index.mjs';
import { Client } from '../.nexus/browser-check/node_modules/@modelcontextprotocol/sdk/dist/esm/client/index.js';
import { StreamableHTTPClientTransport } from '../.nexus/browser-check/node_modules/@modelcontextprotocol/sdk/dist/esm/client/streamableHttp.js';
import { UnauthorizedError } from '../.nexus/browser-check/node_modules/@modelcontextprotocol/sdk/dist/esm/client/auth.js';

const LOCAL = 'http://127.0.0.1:4792';
const PUBLIC = 'http://127.0.0.1:4793';
const fixture = resolve('.nexus/remote-fixture');
const project = join(fixture, 'project');
const bare = join(fixture, 'origin.git');
const runtime = process.argv.includes('--host') ? 'host' : 'docker';
const engine = process.env.NEXUS_ENGINE ?? 'claude';
const slash = (path) => path.replace(/\\/g, '/');
const git = (...args) => execFileSync('git', args, { encoding: 'utf8' }).trim();

await rm(fixture, { recursive: true, force: true });
await mkdir(project, { recursive: true });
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
[hooks]
pre_exit = ["node --test"]
[exit_criteria]
require_hooks_pass = true
max_self_heal_retries = 3
`);
// 결과 브랜치를 올릴 곳은 이 폴더 안의 임시 bare 저장소다. 이 저장소의 원격은 건드리지 않는다.
await writeFile(join(project, 'README.md'), '# remote fixture\n');
git('init', '-q', '-b', 'main', project);
git('-C', project, 'config', 'user.name', 'NexusForge Fixture');
git('-C', project, 'config', 'user.email', 'fixture@example.invalid');
git('-C', project, 'config', 'commit.gpgsign', 'false');
git('-C', project, 'add', '-A');
git('-C', project, 'commit', '-q', '-m', 'first');
git('init', '-q', '--bare', '-b', 'main', bare);
git('-C', project, 'remote', 'add', 'origin', bare);
git('-C', project, 'push', '-q', 'origin', 'main');
const head = git('-C', project, 'rev-parse', 'HEAD');
await writeFile(join(fixture, 'remote.toml'), `enabled = true
public_url = "${PUBLIC}"
port = 4793
bind = "127.0.0.1"
trusted_proxy = false
max_active_runs = 3
${runtime === 'host' ? '# --host: Docker 없는 PC 에서만. 호스트 실행 하네스를 원격으로 쓰려면 명시적으로 허용해야 한다.\nallow_host_runtime = true\n' : ''}
[[project]]
id = "demo"
name = "원격 검증 프로젝트"
repo_path = "${slash(project)}"
push_remote = "origin"
`);

const serverEnv = { ...process.env, PATH: join(homedir(), '.local', 'bin') + delimiter + process.env.PATH,
  NEXUS_ROOT: fixture, NEXUS_DATA: join(fixture, 'data'), NEXUS_STUDIO: resolve('studio/out'), PORT: '4792', NEXUS_PACE_MS: '0' };
delete serverEnv.CLAUDECODE;
const server = spawn(resolve('target/debug/nexusforge.exe'), [], { windowsHide: true, env: serverEnv, stdio: ['ignore', 'pipe', 'pipe'] });
server.stdout.on('data', (data) => process.stdout.write(data));
server.stderr.on('data', (data) => process.stderr.write(data));

/** RFC 6238 TOTP(SHA-1, 30초, 6자리). 비밀키와 코드는 출력하지 않는다. */
function totp(secret, step) {
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';
  let bits = '';
  for (const c of secret.replace(/[\s=]/g, '').toUpperCase()) bits += alphabet.indexOf(c).toString(2).padStart(5, '0');
  const key = Buffer.from(bits.match(/.{8}/g).map((byte) => parseInt(byte, 2)));
  const counter = Buffer.alloc(8);
  counter.writeBigUInt64BE(BigInt(step));
  const mac = createHmac('sha1', key).update(counter).digest();
  const at = mac[mac.length - 1] & 15;
  return String((mac.readUInt32BE(at) & 0x7fffffff) % 1_000_000).padStart(6, '0');
}
const stepNow = () => Math.floor(Date.now() / 30_000);

/** 메모리에만 두는 OAuth 클라이언트 저장소(MCP SDK 의 OAuthClientProvider). */
class Provider {
  constructor(name) {
    this.redirect = `http://127.0.0.1:4794/callback/${name}`;
    this.name = name;
  }
  get redirectUrl() { return this.redirect; }
  get clientMetadata() {
    return { client_name: `verify-remote ${this.name}`, redirect_uris: [this.redirect], grant_types: ['authorization_code', 'refresh_token'],
      response_types: ['code'], token_endpoint_auth_method: 'none' };
  }
  clientInformation() { return this.client; }
  saveClientInformation(info) { this.client = info; }
  tokens() { return this.saved; }
  saveTokens(tokens) { this.saved = tokens; }
  redirectToAuthorization(url) { this.pending = url; }
  saveCodeVerifier(verifier) { this.verifier = verifier; }
  codeVerifier() { return this.verifier; }
}

const errors = [];
/** 페이지 오류와 콘솔 오류를 모은다. 일부러 거절당하는 페이지(refused)는 그 응답의 "Failed to load resource" 만 뺀다. */
function watch(page, refused = false) {
  page.setDefaultTimeout(30_000);
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('console', (message) => {
    if (message.type() !== 'error') return;
    if (refused && /^Failed to load resource: the server responded with a status of 403\b/.test(message.text())) return;
    errors.push(message.text());
  });
}

/** 로컬 관리 API(Studio 의 원격 접속 화면이 쓰는 것) */
async function admin(path, body) {
  const response = await fetch(`${LOCAL}/api/remote${path}`, body === undefined ? {} : {
    method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body),
  });
  const json = await response.json();
  assert(response.ok, `${path}: ${response.status} ${json.error ?? ''}`);
  return json;
}

/** 처음 로그인(비밀번호 변경, TOTP 등록)과 동의를 브라우저로 하고 인가 코드를 돌려준다. */
async function firstLogin(context, provider, account, temporary) {
  const page = await context.newPage();
  watch(page);
  let reached;
  const callback = new Promise((done) => { reached = done; });
  await page.route(`${provider.redirect}**`, (route) => {
    reached(new URL(route.request().url()));
    return route.fulfill({ contentType: 'text/html', body: '<!doctype html><title>callback</title><p>ok</p>' });
  });
  await page.goto(provider.pending.href);
  await page.getByLabel('아이디', { exact: true }).fill(account.id);
  await page.getByLabel('비밀번호', { exact: true }).fill(temporary);
  await page.getByRole('button', { name: '다음', exact: true }).click();
  // 첫 로그인: 비밀번호를 바꿔야 다음으로 넘어간다.
  const fresh = randomBytes(18).toString('base64url');
  await page.getByLabel(/^새 비밀번호\(/).fill(fresh);
  await page.getByLabel('새 비밀번호 확인', { exact: true }).fill(fresh);
  await page.getByRole('button', { name: '비밀번호 바꾸기', exact: true }).click();
  // TOTP 등록: 화면의 비밀키 글자로 코드를 계산한다.
  const secret = (await page.locator('p', { hasText: '비밀키:' }).locator('code').textContent()).trim();
  account.enrolledStep = stepNow();
  await page.getByLabel('코드', { exact: true }).fill(totp(secret, account.enrolledStep));
  await page.getByRole('button', { name: '등록', exact: true }).click();
  // 동의 화면은 클라이언트 이름을 확인되지 않은 이름으로 보이고 돌아갈 주소를 함께 보인다.
  await page.getByText('(확인되지 않은 이름)', { exact: true }).waitFor();
  await page.getByText('http://127.0.0.1:4794', { exact: true }).waitFor();
  await page.getByRole('button', { name: '허용', exact: true }).click();
  const back = await callback;
  assert.equal(back.searchParams.get('error'), null, `consent: ${back.searchParams.get('error')}`);
  const code = back.searchParams.get('code');
  assert(code, 'no authorization code');
  await page.close();
  return code;
}

/** MCP SDK 로 붙는다: 401 → 동적 등록 → 인가(브라우저) → 토큰 → 다시 연결. */
async function connect(context, account, temporary) {
  const provider = new Provider(account.id);
  const url = new URL(`${PUBLIC}/mcp`);
  const first = new StreamableHTTPClientTransport(url, { authProvider: provider });
  await assert.rejects(new Client({ name: 'verify-remote', version: '1.0.0' }).connect(first), (e) => e instanceof UnauthorizedError);
  assert(provider.client?.client_id, 'dynamic registration did not happen');
  assert.equal(provider.pending?.searchParams.get('code_challenge_method'), 'S256');
  assert(provider.pending.searchParams.get('code_challenge'), 'no PKCE challenge');
  const code = await firstLogin(context, provider, account, temporary);
  await first.finishAuth(code);
  assert(provider.saved?.access_token && provider.saved?.refresh_token, 'no tokens');
  const client = new Client({ name: 'verify-remote', version: '1.0.0' });
  await client.connect(new StreamableHTTPClientTransport(url, { authProvider: provider }));
  return { client, provider };
}

const text = (result) => result.content.map((part) => part.text ?? '').join('\n');
async function call(client, name, args = {}) {
  const result = await client.callTool({ name, arguments: args }, undefined, { timeout: 120_000 });
  assert(!result.isError, `${name}: ${text(result)}`);
  return text(result);
}
const field = (out, key) => out.match(new RegExp(`^${key}: (.+)$`, 'm'))?.[1];

/** `get_run` 을 next_seq 로 이어 부르며 상태가 wanted 중 하나가 될 때까지 기다린다. */
async function waitFor(client, runId, wanted, minutes) {
  const deadline = Date.now() + minutes * 60_000;
  let after = 0;
  let log = '';
  while (Date.now() < deadline) {
    const out = await call(client, 'get_run', { run_id: runId, after_seq: after, wait_seconds: 40 });
    const status = field(out, 'status');
    after = Number(field(out, 'next_seq'));
    log += `${out}\n`;
    if (wanted.includes(status)) return { status, out };
    assert(!['failed', 'stopped'].includes(status), `run ${runId} ended as ${status}:\n${log.slice(-3000)}`);
  }
  throw new Error(`run ${runId} did not reach ${wanted.join('/')} in ${minutes} min:\n${log.slice(-3000)}`);
}

let browser;
const clients = [];
try {
  for (let i = 0; i < 100; i++) {
    try { if ((await fetch(`${LOCAL}/api/bootstrap`)).ok) break; } catch {}
    await new Promise((done) => setTimeout(done, 100));
  }
  const probe = await fetch(`${LOCAL}/api/sandbox/status`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}' });
  const sandbox = await probe.json();
  assert.equal(sandbox.runtime, runtime);
  assert(sandbox.ready, sandbox.detail);
  const overview = await admin('');
  assert.equal(overview.enabled, true, overview.error);
  assert.equal(overview.mcpUrl, `${PUBLIC}/mcp`);
  // 공개 포트에는 로컬 API 와 Studio 가 없다.
  for (const path of ['/api/bootstrap', '/']) assert.equal((await fetch(`${PUBLIC}${path}`)).status, 404, path);

  const member = { id: 'kim', name: 'Kim Remote', email: 'kim@example.invalid', role: 'member' };
  const viewer = { id: 'lee', name: 'Lee Viewer', email: 'lee@example.invalid', role: 'viewer' };
  const memberPassword = (await admin('/accounts', member)).password;
  const viewerPassword = (await admin('/accounts', viewer)).password;

  browser = await chromium.launch({ headless: true, executablePath: 'C:/Program Files/Google/Chrome/Application/chrome.exe' });
  const memberBrowser = await browser.newContext();
  const kim = await connect(memberBrowser, member, memberPassword);
  clients.push(kim.client);
  const tools = (await kim.client.listTools()).tools.map((tool) => tool.name).sort();
  assert.deepEqual(tools, ['get_changes', 'get_run', 'list_engines', 'list_files', 'list_projects', 'list_runs', 'list_sops',
    'read_file', 'send_message', 'start_chat', 'start_sop', 'stop_run']);
  assert.match(await call(kim.client, 'list_engines'), new RegExp(`^${engine} · `, 'm'));
  const projects = await call(kim.client, 'list_projects');
  assert.match(projects, /^demo · /m);
  assert(!projects.includes(slash(fixture)) && !projects.includes(fixture), 'list_projects shows a path');

  // 실제 엔진으로 대화 지시 하나: 파일을 만들고 read_file 로 읽힌다.
  const chatId = field(await call(kim.client, 'start_chat', { engine }), 'run_id');
  assert.match(chatId, /^[0-9a-f]{12}$/);
  await call(kim.client, 'send_message', { run_id: chatId, wait_seconds: 50,
    text: 'Write a file named hello.txt whose whole content is the single line: remote ok. Do nothing else.' });
  await waitFor(kim.client, chatId, ['idle'], 6);
  assert.match(await call(kim.client, 'list_files', { run_id: chatId }), /^hello\.txt · /m);
  assert.match(await call(kim.client, 'read_file', { run_id: chatId, path: 'hello.txt' }), /remote ok/);

  // 시뮬레이션 SOP 를 프로젝트에서 시작해 승인 페이지로 끝까지 간다.
  const started = await call(kim.client, 'start_sop', { sop_id: 'fullstack-feature', goal: '원격 검증용 슬러그 기능', project: 'demo' });
  assert.match(started.split('\n')[0], /^시뮬레이션 에이전트/);
  assert.equal(field(started, 'simulated'), 'true');
  const sopId = field(started, 'run_id');
  const approvalPage = await memberBrowser.newPage();
  watch(approvalPage);
  let approvals = 0;
  for (;;) {
    const { status, out } = await waitFor(kim.client, sopId, ['waiting_approval', 'completed'], 5);
    if (status === 'completed') break;
    assert.equal(field(out, 'approval_url'), `${PUBLIC}/approve/${sopId}`);
    await approvalPage.goto(field(out, 'approval_url'));
    await approvalPage.getByText('시뮬레이션 에이전트', { exact: false }).first().waitFor();
    await Promise.all([approvalPage.waitForEvent('load'), approvalPage.getByRole('button', { name: '승인', exact: true }).click()]);
    assert.equal(approvalPage.url(), `${PUBLIC}/approve/${sopId}`);
    approvals += 1;
    assert(approvals <= 5, 'too many approvals');
  }
  assert(approvals >= 1, 'the SOP never asked for approval');

  // 올리기: 변경을 보고 커밋하고 올리면 bare 저장소에 결과 브랜치만 생기고 작성자가 그 팀원이다.
  const changes = await call(kim.client, 'get_changes', { run_id: sopId });
  const branch = `nexus/${sopId}`;
  assert.equal(field(changes, '결과 브랜치'), branch);
  assert.equal(field(changes, 'publish_url'), `${PUBLIC}/publish/${sopId}`);
  await approvalPage.goto(field(changes, 'publish_url'));
  await approvalPage.getByLabel('커밋 메시지', { exact: true }).fill('원격 검증: 슬러그 기능');
  const secretBox = approvalPage.locator('input[name="secrets_reviewed"]');
  if (await secretBox.count()) await secretBox.check();
  const p1Box = approvalPage.locator('input[name="p1_reviewed"]');
  if (await p1Box.count()) await p1Box.check();
  await approvalPage.getByRole('button', { name: '커밋하고 올리기', exact: true }).click();
  await approvalPage.getByRole('heading', { name: '올렸습니다', exact: true }).waitFor({ timeout: 90_000 });
  const branches = git('--git-dir', bare, 'for-each-ref', '--format=%(refname:short)', 'refs/heads').split('\n').sort();
  assert.deepEqual(branches, ['main', branch]);
  const author = git('--git-dir', bare, 'log', '-1', '--format=%an <%ae>', branch);
  assert.equal(author, `${member.name} <${member.email}>`);
  assert.equal(git('--git-dir', bare, 'rev-parse', 'main'), head);
  assert.equal(git('-C', project, 'rev-parse', '--abbrev-ref', 'HEAD'), 'main');
  assert.equal(git('-C', project, 'rev-parse', 'HEAD'), head);
  assert.equal(git('-C', project, 'status', '--porcelain'), '');
  assert.equal(field(await call(kim.client, 'get_changes', { run_id: sopId }), 'pushed_branch'), branch);
  await approvalPage.screenshot({ path: '.nexus/remote-publish.png', fullPage: true });

  // viewer: 읽기는 되고, start_sop 은 HTTP 403 insufficient_scope 로 거절된다. 승인·올리기 페이지는 남의 실행이라 403.
  const viewerBrowser = await browser.newContext();
  const lee = await connect(viewerBrowser, viewer, viewerPassword);
  clients.push(lee.client);
  assert.match(await call(lee.client, 'list_runs'), new RegExp(sopId));
  const before = await call(kim.client, 'list_runs', { all: true });
  await assert.rejects(lee.client.callTool({ name: 'start_sop', arguments: { sop_id: 'fullstack-feature', goal: 'viewer' } }));
  const raw = await fetch(`${PUBLIC}/mcp`, { method: 'POST', headers: {
    authorization: `Bearer ${lee.provider.saved.access_token}`, 'content-type': 'application/json', accept: 'application/json, text/event-stream',
  }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'start_sop', arguments: { sop_id: 'fullstack-feature', goal: 'viewer' } } }) });
  assert.equal(raw.status, 403);
  assert.match(raw.headers.get('www-authenticate') ?? '', /insufficient_scope/);
  assert.equal(await call(kim.client, 'list_runs', { all: true }), before, 'viewer started a run');
  const viewerPage = await viewerBrowser.newPage();
  watch(viewerPage, true);
  for (const path of [`/approve/${sopId}`, `/publish/${sopId}`]) assert.equal((await viewerPage.goto(`${PUBLIC}${path}`)).status(), 403, path);

  assert.deepEqual(errors, []);
  await writeFile('.nexus/remote-verification.json', JSON.stringify({
    checkedAt: new Date().toISOString(), runtime, engine, publicUrl: PUBLIC, tools,
    chat: { runId: chatId, file: 'hello.txt' },
    sop: { runId: sopId, simulated: true, approvals },
    publish: { branch, branches, author },
    viewer: { startSop: raw.status },
    browserErrors: errors.length,
  }, null, 2));
  console.log(`PASS: remote MCP over OAuth (dynamic registration, PKCE, first login with TOTP, consent), ${tools.length} tools, real ${engine} chat wrote hello.txt and read_file read it, SIMULATED SOP approved on the approval page (${approvals}) to completion, published ${branch} to a bare repository as ${member.name}, viewer start_sop refused with 403 insufficient_scope; runtime ${runtime}; no browser errors.`);
} finally {
  for (const client of clients) await client.close().catch(() => {});
  await browser?.close();
  server.kill();
}
