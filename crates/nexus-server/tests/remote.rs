//! 원격 접속의 공개 라우터: `remote.toml` 이 있고 켜져 있을 때만 열리고, 적힌 경로만 내준다. 로컬 라우터는 그대로다.

use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use nexus_server::{build_all, AppConfig, Built};
use tower::ServiceExt as _;

/// 시험에 쓰는 공개 주소와, 그 주소로 부를 때의 `Host`
const PUBLIC_URL: &str = "http://127.0.0.1:4788";
const PUBLIC_HOST: &str = "127.0.0.1:4788";
const LOCAL_HOST: &str = "127.0.0.1:4777";
/// 로컬 라우터의 Studio 폴백이 내주는 화면
const STUDIO_PAGE: &str = "<!doctype html><title>studio-fallback</title>";

/// 켜진 원격 설정
fn remote_toml() -> String {
    format!("enabled = true\npublic_url = \"{PUBLIC_URL}\"\nport = 4788\n")
}

/// 만든 서버와 그 폴더. `root` 에 콘텐츠 사본과 `remote.toml` 이, `data` 에 실행 기록과 `remote/`(authgate 파일)가 있다.
pub struct RemoteApp {
    pub built: Built,
    pub root: PathBuf,
    pub data: PathBuf,
}

impl RemoteApp {
    /// 공개 라우터. 원격 접속이 꺼져 있으면 시험이 실패한다.
    pub fn public(&self) -> Router {
        self.built.public.as_ref().expect("공개 라우터가 열려 있어야 한다").0.clone()
    }

    /// 계정을 만들거나 연결을 보는 데 쓰는 authgate 손잡이.
    pub fn gate(&self) -> authgate::Gate {
        self.built.control.remote_gate().expect("원격 접속이 켜져 있어야 한다")
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// 프로젝트 콘텐츠의 사본에 `remote.toml`(없으면 쓰지 않는다)을 두고 `build_all` 을 부른다.
pub fn app_with(name: &str, remote: Option<&str>) -> RemoteApp {
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let base = std::env::temp_dir().join(format!("nexus-remote-app-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (root, data, studio) = (base.join("root"), base.join("data"), base.join("studio"));
    for dir in ["sops", "skills", "templates"] {
        copy_dir(&project.join(dir), &root.join(dir));
    }
    for file in ["harness.toml", "engines.toml"] {
        std::fs::copy(project.join(file), root.join(file)).unwrap();
    }
    if let Some(text) = remote {
        std::fs::write(root.join("remote.toml"), text).unwrap();
    }
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&studio).unwrap();
    std::fs::write(studio.join("index.html"), STUDIO_PAGE).unwrap();
    let cfg = AppConfig { root: root.clone(), data: data.clone(), studio, pace_ms: 0 };
    let built = build_all(cfg, None).expect("build_all 은 원격 설정이 틀려도 성공한다");
    RemoteApp { built, root, data }
}

/// 켜진 `remote.toml`(`public_url = "http://127.0.0.1:4788"`)로 만든 서버.
pub fn remote_app(name: &str) -> RemoteApp {
    app_with(name, Some(&remote_toml()))
}

pub async fn send(app: &Router, method: &str, uri: &str, host: Option<&str>) -> (StatusCode, String) {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(host) = host {
        request = request.header("host", host);
    }
    let response = app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn public_router_exposes_only_the_remote_surface() {
    let app = remote_app("surface");
    let public = app.public();
    for path in ["/api/bootstrap", "/api/runs", "/", "/index.html", "/api/runs/0123456789ab/events", "/studio"] {
        let (status, body) = send(&public, "GET", path, Some(PUBLIC_HOST)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert!(!body.contains("studio-fallback"), "{path}: {body}");
    }
    let (status, _) = send(&public, "POST", "/api/runs", Some(PUBLIC_HOST)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body) = send(&public, "GET", "/.well-known/oauth-authorization-server", Some(PUBLIC_HOST)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let metadata: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(metadata["issuer"], PUBLIC_URL);
    let (status, body) = send(&public, "GET", "/.well-known/oauth-protected-resource/mcp", Some(PUBLIC_HOST)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("nexus:read") && body.contains("nexus:run"), "{body}");

    // 공개 라우터는 CORS 헤더를 내지 않는다.
    let request = Request::get("/.well-known/oauth-authorization-server")
        .header("host", PUBLIC_HOST)
        .header("origin", "https://evil.example")
        .body(Body::empty())
        .unwrap();
    let response = public.clone().oneshot(request).await.unwrap();
    assert!(response.headers().get("access-control-allow-origin").is_none());

    // 주소는 remote.toml 의 bind·port, authgate 의 설정은 NexusForge 의 것이다.
    let addr = app.built.public.as_ref().unwrap().1;
    assert_eq!(addr.to_string(), "127.0.0.1:4788");
    assert!(app.built.remote_error.is_none());
    let gate = app.gate();
    let config = gate.config();
    assert_eq!(config.app_name, "NexusForge");
    assert_eq!(config.resource(), "http://127.0.0.1:4788/mcp");
    assert_eq!(config.data_dir, app.data.join("remote"));
    let scopes: Vec<_> = config.scopes.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(scopes, ["nexus:read", "nexus:run"]);
    let member = config.roles.iter().find(|(role, _)| role == "member").unwrap();
    assert_eq!(member.1, ["nexus:read", "nexus:run"]);
    let viewer = config.roles.iter().find(|(role, _)| role == "viewer").unwrap();
    assert_eq!(viewer.1, ["nexus:read"]);
    assert!(!config.trusted_proxy);
}

#[tokio::test]
async fn local_router_is_unchanged() {
    let app = remote_app("local");
    let local = &app.built.local;
    let (status, body) = send(local, "GET", "/api/bootstrap", Some(LOCAL_HOST)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("\"sops\""));
    // 로컬 라우터에는 OAuth 경로가 없다. 없는 경로는 Studio 화면으로 간다.
    for path in ["/.well-known/oauth-authorization-server", "/oauth/register", "/login"] {
        let (status, body) = send(local, "GET", path, Some(LOCAL_HOST)).await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, STUDIO_PAGE), "{path}");
    }
    // guard_local 도 그대로다: 공개 주소의 Host 로는 부를 수 없다.
    let (status, _) = send(local, "GET", "/api/bootstrap", Some("evil.example")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn remote_is_off_without_the_file_or_when_disabled() {
    let cases = [
        ("missing", None),
        ("disabled", Some(format!("enabled = false\npublic_url = \"{PUBLIC_URL}\"\n"))),
        ("unset", Some(format!("public_url = \"{PUBLIC_URL}\"\n"))),
        // 꺼져 있으면 주소를 검사하지 않는다.
        ("disabled-bad", Some("enabled = false\npublic_url = \"https://h/x/\"\n".to_string())),
    ];
    for (name, text) in cases {
        let app = app_with(&format!("off-{name}"), text.as_deref());
        assert!(app.built.public.is_none(), "{name}");
        assert!(app.built.remote_error.is_none(), "{name}");
        assert!(app.built.control.remote_gate().is_none(), "{name}");
        assert!(!app.data.join("remote").exists(), "{name}: 꺼져 있으면 authgate 폴더를 만들지 않는다");
        let (status, _) = send(&app.built.local, "GET", "/api/bootstrap", Some(LOCAL_HOST)).await;
        assert_eq!(status, StatusCode::OK, "{name}");
    }
}

#[tokio::test]
async fn a_bad_remote_toml_keeps_the_local_server() {
    let cases = [
        ("path", "enabled = true\npublic_url = \"https://h/x/\"\n", "public_url"),
        ("http", "enabled = true\npublic_url = \"http://forge.example\"\n", "public_url"),
        ("parse", "enabled = true\nport = \"x\"\n", "remote.toml"),
        ("bind", &*format!("enabled = true\npublic_url = \"{PUBLIC_URL}\"\nbind = \"not an address\"\n"), "bind"),
    ];
    for (name, text, needle) in cases {
        let app = app_with(&format!("bad-{name}"), Some(text));
        assert!(app.built.public.is_none(), "{name}");
        assert!(app.built.control.remote_gate().is_none(), "{name}");
        let error = app.built.remote_error.as_deref().unwrap_or_else(|| panic!("{name}: 오류 글이 있어야 한다"));
        assert!(error.contains(needle), "{name}: {error}");
        let (status, _) = send(&app.built.local, "GET", "/api/bootstrap", Some(LOCAL_HOST)).await;
        assert_eq!(status, StatusCode::OK, "{name}");
    }
}

#[tokio::test]
async fn wrong_host_is_refused() {
    let app = remote_app("host");
    let public = app.public();
    for host in [Some("127.0.0.1:4777"), Some("localhost:4788"), Some("evil.example"), None] {
        for path in ["/.well-known/oauth-authorization-server", "/login", "/api/bootstrap"] {
            let (status, _) = send(&public, "GET", path, host).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{host:?} {path}");
        }
    }
}

#[tokio::test]
async fn shutdown_closes_the_public_listener() {
    let app = remote_app("shutdown");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = app.public().into_make_service_with_connect_info::<std::net::SocketAddr>();
    let closing = app.built.control.closing();
    let server = tokio::spawn(async move { axum::serve(listener, service).with_graceful_shutdown(closing).await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!server.is_finished(), "shutdown 전에는 열려 있다");
    app.built.control.shutdown().await;
    let closed = tokio::time::timeout(std::time::Duration::from_secs(5), server).await;
    assert!(matches!(closed, Ok(Ok(Ok(())))), "shutdown 뒤에 공개 리스너가 닫힌다: {closed:?}");
}
