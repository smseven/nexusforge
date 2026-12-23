// 검증 스크립트가 함께 쓰는 이 PC 의 실행 파일 찾기: 서버 실행 파일과 Chrome.
// 경로를 스크립트마다 Windows 것으로 적어 두지 않고, 운영체제에 맞는 자리에서 찾는다. 환경 변수로 직접 정할 수도 있다.
import { existsSync } from 'node:fs';
import { join, resolve } from 'node:path';

/**
 * 서버 실행 파일. `NEXUS_SERVER_BIN` 이 있으면 그것, 없으면 `target/debug/nexusforge`(Windows 는 `.exe`).
 * 저장소 맨 위에서 실행한다고 본다. 없으면 빌드하라고 알린다.
 */
export function serverBinary() {
  const path = process.env.NEXUS_SERVER_BIN
    ? resolve(process.env.NEXUS_SERVER_BIN)
    : resolve('target/debug', process.platform === 'win32' ? 'nexusforge.exe' : 'nexusforge');
  if (!existsSync(path)) {
    throw new Error(`서버 실행 파일이 없습니다: ${path}. 먼저 \`cargo build -p nexus-server\` 를 돌리거나 NEXUS_SERVER_BIN 으로 경로를 주세요.`);
  }
  return path;
}

function chromeCandidates() {
  const env = process.env;
  if (process.platform === 'win32') {
    return [env.PROGRAMFILES, env['PROGRAMFILES(X86)'], env.LOCALAPPDATA]
      .filter(Boolean)
      .map((base) => join(base, 'Google', 'Chrome', 'Application', 'chrome.exe'));
  }
  if (process.platform === 'darwin') {
    return ['/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', '/Applications/Chromium.app/Contents/MacOS/Chromium'];
  }
  return ['/usr/bin/google-chrome', '/usr/bin/google-chrome-stable', '/usr/bin/chromium', '/usr/bin/chromium-browser', '/snap/bin/chromium'];
}

/** 이 PC 의 Chrome(또는 Chromium) 실행 파일. `NEXUS_CHROME` 이 있으면 그것. 찾지 못하면 어디를 봤는지 알린다. */
export function chromePath() {
  const candidates = process.env.NEXUS_CHROME ? [process.env.NEXUS_CHROME] : chromeCandidates();
  const found = candidates.find((path) => existsSync(path));
  if (!found) {
    throw new Error(`Chrome 을 찾지 못했습니다(${candidates.join(', ')}). NEXUS_CHROME 으로 실행 파일 경로를 주세요.`);
  }
  return found;
}

/** Playwright 의 `chromium.launch` 에 넘길 옵션: 화면 없이, 이 PC 의 Chrome 으로. */
export function chromeOptions() {
  return { headless: true, executablePath: chromePath() };
}

/**
 * 페이지에서 난 오류를 `errors` 에 모은다: 스크립트 오류와, Studio 자신이 Content-Security-Policy 에 막힌 것.
 * 정책에 막힌 것은 스크립트 오류로 잡히지 않고 콘솔에만 남는다. 화면이 정책 때문에 조용히 덜 동작하는 것을 놓치지 않게 한다.
 * 격리 프레임(`about:srcdoc`, 에이전트가 만든 설계 문서)에서 막힌 것은 세지 않는다: 그 문서가 바깥을 부르지 못하게
 * 막는 것은 의도한 동작이다.
 */
export function watchPage(page, errors) {
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('console', (message) => {
    if (message.type() !== 'error' || !/Content Security Policy/i.test(message.text())) return;
    if ((message.location()?.url ?? '').startsWith('about:')) return;
    errors.push(message.text());
  });
}
