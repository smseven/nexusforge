//! 개발 중인 앱의 미리보기. 사람이 Studio 에서 요청할 때만 하네스의 `[preview] command` 를
//! `sandbox::serve` 로 띄운다. 에이전트는 미리보기를 띄우거나 멈출 수 없다.
//! 서버의 출력은 화면에만 보여 주고, 실행 이벤트나 감사 로그에 싣지 않는다.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use crate::config::HarnessConfig;
use crate::sandbox::{self, Service};

/// 화면에 보여 줄 서버 출력의 최대 크기(바이트). 넘으면 앞을 버린다.
const LOG_LIMIT: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// 띄웠고 응답을 기다리는 중
    Starting,
    /// 응답한다. 화면에 띄울 수 있다.
    Ready,
    /// 서버가 스스로 끝났다
    Exited,
    /// 제한 시간 안에 응답하지 않아 멈췄다
    Failed,
    /// 사람이 멈췄다
    Stopped,
}

impl State {
    fn running(self) -> bool {
        matches!(self, State::Starting | State::Ready)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub state: State,
    /// 화면이 띄울 주소. 이 PC 의 127.0.0.1 에만 열린다.
    pub url: String,
    pub port: u16,
    pub exit_code: Option<i32>,
    pub message: Option<String>,
    /// 서버 출력의 끝부분(색 코드를 걷어 낸 글)
    pub log: String,
}

struct Inner {
    state: State,
    exit_code: Option<i32>,
    message: Option<String>,
}

pub struct PreviewServer {
    port: u16,
    url: String,
    inner: Mutex<Inner>,
    log: Arc<Mutex<VecDeque<u8>>>,
    service: tokio::sync::Mutex<Option<Service>>,
}

impl PreviewServer {
    /// 미리보기 서버를 띄운다. 띄우지 못하면 그 이유.
    pub async fn start(cfg: &HarnessConfig, workspace: &Path) -> Result<Arc<Self>, String> {
        let preview = cfg.preview.clone().ok_or("하네스에 미리보기 설정([preview])이 없습니다")?;
        let port = free_port().map_err(|e| format!("미리보기에 쓸 포트를 고르지 못했습니다: {e}"))?;
        let mut service = sandbox::serve(cfg, workspace, port).await?;
        let path = if preview.path.starts_with('/') { preview.path.clone() } else { format!("/{}", preview.path) };
        let log = Arc::new(Mutex::new(VecDeque::new()));
        let (stdout, stderr) = service.take_output();
        if let Some(out) = stdout {
            tokio::spawn(collect(out, log.clone()));
        }
        if let Some(err) = stderr {
            tokio::spawn(collect(err, log.clone()));
        }
        let server = Arc::new(Self {
            port,
            url: format!("http://127.0.0.1:{port}{path}"),
            inner: Mutex::new(Inner { state: State::Starting, exit_code: None, message: None }),
            log,
            service: tokio::sync::Mutex::new(Some(service)),
        });
        tokio::spawn(watch(Arc::downgrade(&server), Duration::from_millis(preview.ready_timeout_ms)));
        Ok(server)
    }

    pub fn is_running(&self) -> bool {
        self.inner.lock().unwrap().state.running()
    }

    pub fn status(&self) -> Status {
        let inner = self.inner.lock().unwrap();
        let bytes: Vec<u8> = self.log.lock().unwrap().iter().copied().collect();
        Status {
            state: inner.state,
            url: self.url.clone(),
            port: self.port,
            exit_code: inner.exit_code,
            message: inner.message.clone(),
            log: strip_ansi(&String::from_utf8_lossy(&bytes)),
        }
    }

    /// 서버와 그 아래 프로세스를 끝낸다. 이미 끝났으면 아무것도 하지 않는다.
    pub async fn stop(&self) {
        self.finish(State::Stopped, None, None).await;
    }

    async fn finish(&self, state: State, exit_code: Option<i32>, message: Option<String>) {
        {
            let mut inner = self.inner.lock().unwrap();
            if !inner.state.running() {
                return;
            }
            *inner = Inner { state, exit_code, message };
        }
        if let Some(service) = self.service.lock().await.take() {
            service.stop().await;
        }
    }
}

/// 서버가 응답하는지, 스스로 끝났는지, 제한 시간을 넘겼는지 지켜본다.
async fn watch(server: Weak<PreviewServer>, timeout: Duration) {
    let started = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_millis(400)).await;
        let Some(server) = server.upgrade() else { return };
        let exited = match server.service.lock().await.as_mut() {
            Some(service) => service.exited(),
            None => return,
        };
        if let Some(code) = exited {
            let message = match code {
                Some(0) => "미리보기 서버가 끝났습니다".to_string(),
                Some(code) => format!("미리보기 서버가 오류로 끝났습니다(종료 코드 {code}). 아래 출력을 확인하세요"),
                None => "미리보기 서버가 끝났습니다".to_string(),
            };
            server.finish(State::Exited, code, Some(message)).await;
            return;
        }
        let state = server.inner.lock().unwrap().state;
        match state {
            State::Starting => {
                if responds(server.port).await {
                    let mut inner = server.inner.lock().unwrap();
                    if inner.state == State::Starting {
                        inner.state = State::Ready;
                    }
                } else if started.elapsed() > timeout {
                    let message = format!("{}초 안에 응답하지 않아 미리보기를 멈췄습니다. 아래 출력을 확인하세요", timeout.as_secs());
                    server.finish(State::Failed, None, Some(message)).await;
                    return;
                }
            }
            State::Ready => {}
            _ => return,
        }
    }
}

/// 그 포트가 HTTP 로 무엇이든 돌려주는가. 연결만 받는 것으로는 부족하다:
/// Docker 는 컨테이너 안의 서버가 듣기 전에도 열어 둔 포트로 연결을 받는다.
async fn responds(port: u16) -> bool {
    let probe = async {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        stream.write_all(b"HEAD / HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n").await.ok()?;
        let mut byte = [0u8; 1];
        let n = stream.read(&mut byte).await.ok()?;
        (n > 0).then_some(())
    };
    // 개발 서버는 첫 요청에서 화면을 컴파일하느라 오래 걸릴 수 있다.
    matches!(tokio::time::timeout(Duration::from_secs(60), probe).await, Ok(Some(())))
}

fn free_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}

async fn collect<R: AsyncRead + Unpin>(mut reader: R, log: Arc<Mutex<VecDeque<u8>>>) {
    let mut buffer = vec![0u8; 8 * 1024];
    loop {
        let n = match reader.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        let mut log = log.lock().unwrap();
        log.extend(&buffer[..n]);
        let over = log.len().saturating_sub(LOG_LIMIT);
        log.drain(..over);
    }
}

fn strip_ansi(text: &str) -> String {
    static ANSI: OnceLock<regex::Regex> = OnceLock::new();
    let re = ANSI.get_or_init(|| regex::Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07]*\x07").unwrap());
    re.replace_all(text, "").replace("\r\n", "\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Preview;

    fn host_config(command: &str) -> HarnessConfig {
        HarnessConfig {
            preview: Some(Preview { command: command.into(), ready_timeout_ms: 20_000, ..Preview::default() }),
            ..HarnessConfig::default()
        }
    }

    #[test]
    fn color_codes_are_removed_from_the_log() {
        assert_eq!(strip_ansi("\x1b[32m✓\x1b[39m Ready in 1.2s\r\n"), "✓ Ready in 1.2s\n");
    }

    #[test]
    fn placeholders_are_filled_with_the_chosen_port_and_host() {
        assert_eq!(sandbox::fill_preview("next dev -p {port} -H {host}", 5123, "127.0.0.1"), "next dev -p 5123 -H 127.0.0.1");
    }

    #[tokio::test]
    async fn a_missing_preview_command_is_refused() {
        let dir = std::env::temp_dir();
        assert!(PreviewServer::start(&HarnessConfig::default(), &dir).await.is_err());
        assert!(PreviewServer::start(&host_config("  "), &dir).await.is_err());
    }

    #[tokio::test]
    async fn docker_preview_refuses_a_closed_network() {
        let mut cfg = host_config("node server.js");
        cfg.sandbox.runtime = crate::config::Runtime::Docker;
        for network in ["none", "host", "container:x", "--privileged"] {
            cfg.preview.as_mut().unwrap().network = network.into();
            let err = PreviewServer::start(&cfg, &std::env::temp_dir()).await.err().expect("거부해야 한다");
            assert!(err.contains("쓸 수 없습니다"), "{network}: {err}");
        }
    }

    #[tokio::test]
    async fn a_host_preview_becomes_ready_and_stops_with_its_children() {
        let dir = std::env::temp_dir().join(format!("nexus-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let server_js = "const http = require('http');\n\
            console.log('\\x1b[32mlistening\\x1b[0m on', process.env.PORT);\n\
            http.createServer((q, s) => s.end('hello preview')).listen(Number(process.env.PORT), process.env.HOST);\n";
        std::fs::write(dir.join("server.js"), server_js).unwrap();
        let server = PreviewServer::start(&host_config("node server.js"), &dir).await.expect("띄워야 한다");
        let deadline = Instant::now() + Duration::from_secs(20);
        while server.status().state == State::Starting && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let status = server.status();
        assert_eq!(status.state, State::Ready, "{status:?}");
        assert!(status.url.starts_with("http://127.0.0.1:"));
        assert!(status.log.contains("listening on"), "{}", status.log);
        server.stop().await;
        assert_eq!(server.status().state, State::Stopped);
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", status.port)).await.is_err(), "멈춘 뒤에는 포트가 닫혀야 한다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_crashing_preview_reports_its_exit_code() {
        let server = PreviewServer::start(&host_config("node -e \"console.error('boom'); process.exit(3)\""), &std::env::temp_dir())
            .await
            .expect("띄워야 한다");
        let deadline = Instant::now() + Duration::from_secs(20);
        while server.is_running() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let status = server.status();
        assert_eq!(status.state, State::Exited);
        assert_eq!(status.exit_code, Some(3));
        assert!(status.log.contains("boom"));
    }
}
