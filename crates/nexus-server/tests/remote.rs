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

// ---- OAuth 로 토큰 받기 ----

/// 시험 클라이언트의 redirect 주소와 PKCE 값(RFC 7636 부록 B 의 예)
const REDIRECT: &str = "http://127.0.0.1:9/cb";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const NEW_PASSWORD: &str = "correct horse battery staple";

struct Reply {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: String,
}

impl Reply {
    fn location(&self) -> String {
        assert_eq!(self.status, StatusCode::SEE_OTHER, "{}", self.body);
        self.headers.get("location").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string()
    }
}

async fn send_request(app: &Router, request: Request<Body>) -> Reply {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024).await.unwrap();
    Reply { status, headers, body: String::from_utf8_lossy(&bytes).into_owned() }
}

/// `application/x-www-form-urlencoded` 로 만든다(영문·숫자·`-._~` 밖은 모두 %XX).
fn encode(pairs: &[(&str, &str)]) -> String {
    let escape = |text: &str| {
        text.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    pairs.iter().map(|(k, v)| format!("{}={}", escape(k), escape(v))).collect::<Vec<_>>().join("&")
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                out.push(u8::from_str_radix(&text[i + 1..i + 3], 16).unwrap());
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap()
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

/// 페이지의 숨은 칸(이름, 값). 같은 이름은 처음 것만.
fn hidden_fields(html: &str) -> Vec<(String, String)> {
    let mut fields: Vec<(String, String)> = Vec::new();
    for piece in html.split(r#"<input type="hidden" name=""#).skip(1) {
        let (name, rest) = piece.split_once('"').unwrap();
        let value = rest.split_once(r#"value=""#).unwrap().1.split_once('"').unwrap().0;
        if !fields.iter().any(|(n, _)| n == name) {
            fields.push((name.to_string(), unescape(value)));
        }
    }
    fields
}

/// 쿠키를 손으로 들고 다니는 브라우저
#[derive(Default)]
struct Browser {
    jar: std::collections::HashMap<String, String>,
}

impl Browser {
    fn build(&self, method: &str, uri: &str) -> axum::http::request::Builder {
        let mut builder = Request::builder().method(method).uri(uri).header("host", PUBLIC_HOST);
        if !self.jar.is_empty() {
            let cookies: Vec<String> = self.jar.iter().map(|(k, v)| format!("{k}={v}")).collect();
            builder = builder.header("cookie", cookies.join("; "));
        }
        builder
    }

    fn keep(&mut self, reply: &Reply) {
        for set in reply.headers.get_all("set-cookie") {
            let set = set.to_str().unwrap();
            let (name, value) = set.split(';').next().unwrap().split_once('=').unwrap();
            if set.contains("Max-Age=0") {
                self.jar.remove(name);
            } else {
                self.jar.insert(name.to_string(), value.to_string());
            }
        }
    }

    async fn get(&mut self, app: &Router, uri: &str) -> Reply {
        let reply = send_request(app, self.build("GET", uri).body(Body::empty()).unwrap()).await;
        self.keep(&reply);
        reply
    }

    /// 페이지의 숨은 칸에 `extra` 를 더해 보낸다.
    async fn submit(&mut self, app: &Router, uri: &str, page: &str, extra: &[(&str, &str)]) -> Reply {
        let mut form = hidden_fields(page);
        form.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let request = self
            .build("POST", uri)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(encode(&pairs)))
            .unwrap();
        let reply = send_request(app, request).await;
        self.keep(&reply);
        reply
    }
}

fn totp_now(secret: &str) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    authgate::accounts::totp_code(secret, now / 30).unwrap()
}

/// 계정을 만들고(관리 함수), 그 계정으로 OAuth 흐름(등록 → 첫 로그인과 계정 설정 → 동의 → 코드 + PKCE 교환)을
/// 공개 라우터에서 끝까지 거쳐 진짜 액세스 토큰을 받는다. 이름은 `이름-<account_id>` 다.
pub async fn token_for(app: &RemoteApp, account_id: &str, role: &str) -> String {
    let public = app.public();
    let name = format!("이름-{account_id}");
    let temporary = app.gate().admin().add_account(account_id, &name, &format!("{account_id}@example.com"), role).unwrap();

    let body = serde_json::json!({ "client_name": "시험 클라이언트", "redirect_uris": [REDIRECT] }).to_string();
    let request = Request::post("/oauth/register")
        .header("host", PUBLIC_HOST)
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();
    let reply = send_request(&public, request).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    let client_id = serde_json::from_str::<serde_json::Value>(&reply.body).unwrap()["client_id"].as_str().unwrap().to_string();

    let resource = format!("{PUBLIC_URL}/mcp");
    let authorize = format!(
        "/oauth/authorize?{}",
        encode(&[
            ("response_type", "code"),
            ("client_id", &client_id),
            ("redirect_uri", REDIRECT),
            ("code_challenge", CHALLENGE),
            ("code_challenge_method", "S256"),
            ("state", "st"),
            ("resource", &resource),
        ])
    );
    let mut browser = Browser::default();
    let login = browser.get(&public, &authorize).await.location();
    let page = browser.get(&public, &login).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    let next = browser.submit(&public, "/login", &page.body, &[("id", account_id), ("password", &temporary)]).await.location();
    let page = browser.get(&public, &next).await;
    let next = browser
        .submit(&public, "/account", &page.body, &[("new_password", NEW_PASSWORD), ("confirm_password", NEW_PASSWORD)])
        .await
        .location();
    let page = browser.get(&public, &next).await;
    let secret: String = page
        .body
        .split_once("secret=")
        .expect("TOTP 등록 화면이어야 한다")
        .1
        .chars()
        .take_while(|c| c.is_ascii_uppercase() || ('2'..='7').contains(c))
        .collect();
    let next = browser.submit(&public, "/account", &page.body, &[("code", &totp_now(&secret))]).await.location();
    assert_eq!(next, authorize);
    let page = browser.get(&public, &authorize).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    let done = browser.submit(&public, "/oauth/authorize", &page.body, &[("decision", "allow")]).await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.body);
    let target = unescape(done.body.split_once(r#"content="0;url="#).expect("이동 페이지여야 한다").1.split_once('"').unwrap().0);
    let query = target.split_once('?').unwrap().1;
    let code = query.split('&').find_map(|pair| pair.strip_prefix("code=")).map(decode).expect("code 가 있어야 한다");

    let form = encode(&[
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", REDIRECT),
        ("client_id", &client_id),
        ("code_verifier", VERIFIER),
        ("resource", &resource),
    ]);
    let request = Request::post("/oauth/token")
        .header("host", PUBLIC_HOST)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(form))
        .unwrap();
    let reply = send_request(&public, request).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    serde_json::from_str::<serde_json::Value>(&reply.body).unwrap()["access_token"].as_str().unwrap().to_string()
}

// ---- MCP ----

const PROTOCOL: &str = "2025-06-18";

/// `/mcp` 로 JSON-RPC 요청 하나를 보낸다. 상태 코드, 응답 헤더, 본문(JSON 이 아니면 Null).
pub async fn mcp_post(app: &RemoteApp, token: Option<&str>, host: &str, body: serde_json::Value) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
    let mut request = Request::post("/mcp")
        .header("host", host)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", PROTOCOL);
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let reply = send_request(&app.public(), request.body(Body::from(body.to_string())).unwrap()).await;
    (reply.status, reply.headers, serde_json::from_str(&reply.body).unwrap_or(serde_json::Value::Null))
}

/// `initialize` 를 보낸 뒤 `method` 를 부른다. JSON-RPC 응답 전체를 돌려준다.
pub async fn mcp_rpc(app: &RemoteApp, token: &str, method: &str, params: serde_json::Value) -> serde_json::Value {
    let init = mcp_initialize(app, token).await;
    assert!(init.get("result").is_some(), "{init}");
    let body = serde_json::json!({ "jsonrpc": "2.0", "id": 2, "method": method, "params": params });
    let (status, _, reply) = mcp_post(app, Some(token), PUBLIC_HOST, body).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    reply
}

pub async fn mcp_initialize(app: &RemoteApp, token: &str) -> serde_json::Value {
    let body = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": { "name": "시험", "version": "0" } }
    });
    let (status, _, reply) = mcp_post(app, Some(token), PUBLIC_HOST, body).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    reply
}

/// 도구 하나를 부르고 그 결과(`CallToolResult`)를 돌려준다.
pub async fn mcp_call(app: &RemoteApp, token: &str, tool: &str, args: serde_json::Value) -> serde_json::Value {
    let reply = mcp_rpc(app, token, "tools/call", serde_json::json!({ "name": tool, "arguments": args })).await;
    reply.get("result").cloned().unwrap_or_else(|| panic!("{tool}: 결과가 없다: {reply}"))
}

/// 도구 결과의 글 전체와, 오류인지
pub fn tool_text(result: &serde_json::Value) -> (String, bool) {
    let text = result["content"].as_array().map(|items| items.iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"));
    (text.unwrap_or_default(), result["isError"].as_bool().unwrap_or(false))
}

// ---- 실행 만들기 ----

/// 로컬 API 로 시뮬레이션 SOP 실행을 시작한다(호스트 실행, `.env` 보호). 실행 id.
pub async fn start_local_run(app: &RemoteApp) -> String {
    let body = serde_json::json!({
        "sopId": "fullstack-feature",
        "goal": "원격 시험",
        "harnessToml": "[sandbox]\nruntime = 'host'\nallowed_commands = ['node']\n[guardrails]\nblocked_paths = ['.env']\n",
    });
    let request = Request::post("/api/runs")
        .header("host", LOCAL_HOST)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let reply = send_request(&app.built.local, request).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    serde_json::from_str::<serde_json::Value>(&reply.body).unwrap()["runId"].as_str().unwrap().to_string()
}

/// 실행 설정 스냅샷에 요청자를 적어 원격으로 시작한 실행으로 만든다(해시에 들어가지 않는 칸).
pub fn mark_remote(app: &RemoteApp, id: &str, account_id: &str) {
    let path = app.data.join("runs").join(id).join("run.json");
    let mut snapshot: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    snapshot["requestedBy"] = serde_json::json!({ "accountId": account_id, "name": format!("이름-{account_id}") });
    std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
}

/// 원격 요청자가 있는 시뮬레이션 실행. 실행 id.
pub async fn remote_run(app: &RemoteApp, account_id: &str) -> String {
    let id = start_local_run(app).await;
    mark_remote(app, &id, account_id);
    id
}

/// 이 PC 의 경로(데이터 폴더, 콘텐츠 폴더)가 글에 없는지
fn assert_no_local_paths(app: &RemoteApp, text: &str) {
    for path in [&app.data, &app.root] {
        let shown = path.to_string_lossy();
        assert!(!text.contains(&*shown), "로컬 경로가 보인다: {text}");
        assert!(!text.contains(&shown.replace('\\', "/")), "로컬 경로가 보인다: {text}");
    }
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

// ---- MCP 서버와 읽기 도구 ----

/// 설계서 7절의 도구 표. 이 밖의 도구(승인, 커밋, push, 삭제 등)는 두지 않는다.
const DOCUMENTED_TOOLS: [&str; 12] = [
    "list_sops",
    "list_engines",
    "list_projects",
    "start_sop",
    "start_chat",
    "send_message",
    "get_run",
    "list_runs",
    "stop_run",
    "list_files",
    "read_file",
    "get_changes",
];

#[tokio::test]
async fn tool_list_is_exactly_the_documented_twelve() {
    let app = remote_app("mcp-tools");
    let token = token_for(&app, "kim", "member").await;
    let reply = mcp_rpc(&app, &token, "tools/list", serde_json::json!({})).await;
    let mut names: Vec<String> =
        reply["result"]["tools"].as_array().unwrap_or_else(|| panic!("{reply}")).iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    names.sort();
    let mut expected: Vec<String> = DOCUMENTED_TOOLS.iter().map(|s| s.to_string()).collect();
    expected.sort();
    assert_eq!(names, expected);
    for forbidden in ["approve", "commit", "push", "delete", "restore", "export", "preview", "folder"] {
        assert!(!names.iter().any(|n| n.contains(forbidden)), "{forbidden}");
    }
}

#[tokio::test]
async fn mcp_requires_a_token() {
    let app = remote_app("mcp-token");
    let body = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} });
    let (status, headers, _) = mcp_post(&app, None, PUBLIC_HOST, body.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let challenge = headers.get("www-authenticate").and_then(|v| v.to_str().ok()).unwrap_or_default();
    assert!(challenge.contains("resource_metadata="), "{challenge}");
    let (status, _, _) = mcp_post(&app, Some("not-a-token"), PUBLIC_HOST, body).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // bearer 검사는 /mcp 에만 걸린다. 그 밖의 없는 경로는 그대로 404 다.
    for path in ["/mcp/other", "/nope"] {
        let (status, _) = send(&app.public(), "POST", path, Some(PUBLIC_HOST)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn mcp_is_behind_the_host_guard() {
    let app = remote_app("mcp-host");
    let token = token_for(&app, "kim", "member").await;
    let body = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} });
    for host in ["evil.example", LOCAL_HOST, "localhost:4788"] {
        let (status, _, _) = mcp_post(&app, Some(&token), host, body.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{host}");
    }
}

#[tokio::test]
async fn instructions_warn_about_untrusted_content_and_approvals() {
    let app = remote_app("mcp-instructions");
    let token = token_for(&app, "kim", "viewer").await;
    let init = mcp_initialize(&app, &token).await;
    let instructions = init["result"]["instructions"].as_str().unwrap_or_else(|| panic!("{init}"));
    for needle in ["자료", "approval_url", "publish_url", "data"] {
        assert!(instructions.contains(needle), "{needle}: {instructions}");
    }
    assert!(init["result"]["capabilities"]["tools"].is_object(), "{init}");
}

#[tokio::test]
async fn list_projects_hides_paths() {
    let repo = std::env::temp_dir().join(format!("nexus-shop-repo-{}", std::process::id()));
    let repo_path = repo.to_string_lossy().replace('\\', "/");
    let toml = format!(
        "{}\n[[project]]\nid = \"shop-api\"\nname = \"쇼핑몰 API\"\nrepo_path = \"{repo_path}\"\npush_remote = \"origin\"\n",
        remote_toml()
    );
    let app = app_with("mcp-projects", Some(&toml));
    let token = token_for(&app, "kim", "viewer").await;
    let (text, error) = tool_text(&mcp_call(&app, &token, "list_projects", serde_json::json!({})).await);
    assert!(!error, "{text}");
    assert!(text.contains("shop-api") && text.contains("쇼핑몰 API"), "{text}");
    assert!(!text.contains(&repo_path) && !text.contains(&*repo.to_string_lossy()), "{text}");
    assert!(!text.contains("repo_path") && !text.contains("origin"), "{text}");
    assert_no_local_paths(&app, &text);
}

#[tokio::test]
async fn read_tools_list_sops_and_engines() {
    let app = remote_app("mcp-lists");
    let token = token_for(&app, "kim", "viewer").await;
    let (text, error) = tool_text(&mcp_call(&app, &token, "list_sops", serde_json::json!({})).await);
    assert!(!error, "{text}");
    assert!(text.contains("fullstack-feature"), "{text}");
    assert_no_local_paths(&app, &text);
    let (text, error) = tool_text(&mcp_call(&app, &token, "list_engines", serde_json::json!({})).await);
    assert!(!error, "{text}");
    assert!(text.contains("시뮬레이션"), "{text}");
    assert_no_local_paths(&app, &text);
}

#[tokio::test]
async fn local_runs_are_invisible() {
    let app = remote_app("mcp-visibility");
    let kim = token_for(&app, "kim", "member").await;
    let lee = token_for(&app, "lee", "member").await;
    let viewer = token_for(&app, "park", "viewer").await;
    let local = start_local_run(&app).await;
    let mine = remote_run(&app, "kim").await;
    let theirs = remote_run(&app, "lee").await;

    // 로컬에서 시작한 실행은 목록에 없고, id 를 알아도 찾을 수 없다.
    let (text, error) = tool_text(&mcp_call(&app, &kim, "list_runs", serde_json::json!({ "all": true })).await);
    assert!(!error, "{text}");
    assert!(!text.contains(&local), "{text}");
    assert!(text.contains(&mine) && text.contains(&theirs), "{text}");
    assert_no_local_paths(&app, &text);
    for tool in ["get_run", "list_files", "get_changes"] {
        let (text, error) = tool_text(&mcp_call(&app, &kim, tool, serde_json::json!({ "run_id": local })).await);
        assert!(error, "{tool}: {text}");
        assert!(text.contains("찾을 수 없"), "{tool}: {text}");
    }
    let (text, error) = tool_text(&mcp_call(&app, &kim, "read_file", serde_json::json!({ "run_id": local, "path": "a.txt" })).await);
    assert!(error && text.contains("찾을 수 없"), "{text}");

    // 멤버는 기본으로 자기 실행만, all=true 면 원격 실행 전부. 보는 사람은 언제나 전부.
    let (text, _) = tool_text(&mcp_call(&app, &kim, "list_runs", serde_json::json!({})).await);
    assert!(text.contains(&mine) && !text.contains(&theirs) && !text.contains(&local), "{text}");
    let (text, _) = tool_text(&mcp_call(&app, &lee, "list_runs", serde_json::json!({})).await);
    assert!(!text.contains(&mine) && text.contains(&theirs), "{text}");
    let (text, _) = tool_text(&mcp_call(&app, &viewer, "list_runs", serde_json::json!({})).await);
    assert!(text.contains(&mine) && text.contains(&theirs) && !text.contains(&local), "{text}");

    // 읽기 도구는 다른 사람의 원격 실행에도, 보는 사람에게도 된다.
    for token in [&lee, &viewer] {
        let (text, error) = tool_text(&mcp_call(&app, token, "get_run", serde_json::json!({ "run_id": mine })).await);
        assert!(!error, "{text}");
        assert!(text.contains("상태: ") && text.contains("next_seq: "), "{text}");
        assert!(text.contains("시뮬레이션 에이전트"), "{text}");
        assert!(!text.contains("\"type\""), "이벤트 JSON 을 그대로 주지 않는다: {text}");
        assert_no_local_paths(&app, &text);
    }
    let (text, error) = tool_text(&mcp_call(&app, &viewer, "list_files", serde_json::json!({ "run_id": mine })).await);
    assert!(!error, "{text}");
    assert_no_local_paths(&app, &text);
    let (text, error) = tool_text(&mcp_call(&app, &viewer, "get_changes", serde_json::json!({ "run_id": mine })).await);
    assert!(!error, "{text}");
    assert!(text.contains("저장소"), "{text}");

    // 이어 읽기: next_seq 뒤에는 새 기록만 나온다.
    let (text, _) = tool_text(&mcp_call(&app, &kim, "get_run", serde_json::json!({ "run_id": mine })).await);
    let next: u64 = text.lines().find_map(|l| l.strip_prefix("next_seq: ")).unwrap().trim().parse().unwrap();
    let (text, _) = tool_text(&mcp_call(&app, &kim, "get_run", serde_json::json!({ "run_id": mine, "after_seq": next, "wait_seconds": 0 })).await);
    assert!(!text.contains(&format!("#{next} ")), "{text}");

    app.built.control.shutdown().await;
}

#[tokio::test]
async fn scopes_and_unfinished_tools() {
    let app = remote_app("mcp-scopes");
    let viewer = token_for(&app, "park", "viewer").await;
    let member = token_for(&app, "kim", "member").await;
    let call = |tool: &str| serde_json::json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": { "name": tool, "arguments": {} } });
    for tool in ["start_sop", "start_chat", "send_message", "stop_run"] {
        // 스코프가 모자라면 rmcp 에 닿기 전에 403 과 insufficient_scope 다.
        let (status, headers, body) = mcp_post(&app, Some(&viewer), PUBLIC_HOST, call(tool)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{tool}: {body}");
        assert_insufficient_scope(&headers, "nexus:run");
        assert_eq!(body["error"], "insufficient_scope", "{tool}: {body}");
        let (text, error) = tool_text(&mcp_call(&app, &member, tool, serde_json::json!({})).await);
        assert!(error && text.contains("아직"), "{tool}: {text}");
    }
    // 읽기 도구는 viewer 에게도 된다.
    let (status, _, body) = mcp_post(&app, Some(&viewer), PUBLIC_HOST, call("list_sops")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // 묶음(배열)은 하나라도 모자라면 403 이다.
    let batch = serde_json::json!([call("list_sops"), call("stop_run")]);
    let (status, headers, _) = mcp_post(&app, Some(&viewer), PUBLIC_HOST, batch).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_insufficient_scope(&headers, "nexus:run");
    // JSON 이 아닌 본문은 스코프 층이 막지 않고 rmcp 가 답한다.
    let request = Request::post("/mcp")
        .header("host", PUBLIC_HOST)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-protocol-version", PROTOCOL)
        .header("authorization", format!("Bearer {viewer}"))
        .body(Body::from("{not json"))
        .unwrap();
    let reply = send_request(&app.public(), request).await;
    assert_ne!(reply.status, StatusCode::FORBIDDEN, "{}", reply.body);

    // 호출한 사람은 요청마다 토큰에서 다시 읽는다: 역할을 낮추면 바로 다음 호출부터 run 스코프가 없고,
    // 연결을 끊으면 다음 호출이 401 이다.
    let admin = app.gate().admin();
    admin.set_role("kim", "viewer").unwrap();
    let (status, headers, _) = mcp_post(&app, Some(&member), PUBLIC_HOST, call("start_sop")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_insufficient_scope(&headers, "nexus:run");
    let (text, error) = tool_text(&mcp_call(&app, &member, "list_sops", serde_json::json!({})).await);
    assert!(!error, "{text}");
    for grant in admin.grants().into_iter().filter(|g| g.account_id == "kim") {
        assert!(admin.revoke_grant(&grant.grant_id));
    }
    let body = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} });
    let (status, _, _) = mcp_post(&app, Some(&member), PUBLIC_HOST, body).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// 403 의 `WWW-Authenticate`: RFC 6750 의 insufficient_scope, 필요한 스코프, authgate 의 401 과 같은 resource_metadata
fn assert_insufficient_scope(headers: &axum::http::HeaderMap, scope: &str) {
    let challenge = headers.get("www-authenticate").and_then(|v| v.to_str().ok()).unwrap_or_default();
    assert!(challenge.starts_with("Bearer "), "{challenge}");
    assert!(challenge.contains(r#"error="insufficient_scope""#), "{challenge}");
    assert!(challenge.contains(&format!(r#"scope="{scope}""#)), "{challenge}");
    assert!(challenge.contains(&format!(r#"resource_metadata="{PUBLIC_URL}/.well-known/oauth-protected-resource""#)), "{challenge}");
}

#[tokio::test]
async fn read_file_respects_guardrails() {
    let app = remote_app("mcp-read");
    let token = token_for(&app, "kim", "viewer").await;
    let id = remote_run(&app, "kim").await;
    let workspace = app.data.join("runs").join(&id).join("workspace");
    std::fs::write(workspace.join("hello.txt"), "안녕하세요\n둘째 줄\n").unwrap();
    std::fs::write(workspace.join(".env"), "SECRET_VALUE=hunter2\n").unwrap();
    std::fs::write(workspace.join("big.txt"), "가".repeat(100_000)).unwrap();
    std::fs::write(workspace.join("blob.bin"), [0u8, 1, 2, 3, 0, 255]).unwrap();
    std::fs::write(app.data.join("runs").join(&id).join("outside.txt"), "작업 폴더 밖").unwrap();

    let read = |path: &str| {
        let args = serde_json::json!({ "run_id": id, "path": path });
        let (app, token) = (&app, &token);
        async move { tool_text(&mcp_call(app, token, "read_file", args).await) }
    };
    let (text, error) = read("hello.txt").await;
    assert!(!error && text.contains("안녕하세요\n둘째 줄"), "{text}");

    for escape in ["../outside.txt", "../run.json", "..\\run.json", "C:/Windows/win.ini", "/etc/passwd"] {
        let (text, error) = read(escape).await;
        assert!(error, "{escape}: {text}");
        assert!(!text.contains("작업 폴더 밖") && !text.contains("requestedBy"), "{escape}: {text}");
        assert_no_local_paths(&app, &text);
    }
    let (text, error) = read(".env").await;
    assert!(error && text.contains("보호 경로"), "{text}");
    assert!(!text.contains("hunter2"), "{text}");

    let (text, error) = read("big.txt").await;
    assert!(!error, "{}", &text[..200]);
    assert!(text.contains("잘림"), "잘렸다고 알려야 한다");
    assert!(text.len() < 256 * 1024 + 1024, "{}", text.len());
    assert!(text.len() > 250 * 1024, "{}", text.len());

    let (text, error) = read("blob.bin").await;
    assert!(error && text.contains("글 파일"), "{text}");
    let (text, error) = read("missing.txt").await;
    assert!(error, "{text}");
    assert_no_local_paths(&app, &text);

    app.built.control.shutdown().await;
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().expect("git 이 설치돼 있어야 한다");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

#[tokio::test]
async fn get_changes_shows_the_diff_without_the_source_path() {
    let app = remote_app("mcp-changes");
    let token = token_for(&app, "kim", "viewer").await;
    let source = app.root.parent().unwrap().join("source-repo");
    std::fs::create_dir_all(&source).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    git(&source, &["config", "user.name", "Tester"]);
    git(&source, &["config", "user.email", "t@example.com"]);
    std::fs::write(source.join("README.md"), "처음\n").unwrap();
    git(&source, &["add", "."]);
    git(&source, &["commit", "-q", "-m", "init"]);

    let body = serde_json::json!({
        "sopId": "fullstack-feature",
        "goal": "저장소 시험",
        "repoPath": source.to_string_lossy(),
        "harnessToml": "[sandbox]\nruntime = 'host'\nallowed_commands = ['node']\n",
    });
    let request = Request::post("/api/runs")
        .header("host", LOCAL_HOST)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let reply = send_request(&app.built.local, request).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let id = serde_json::from_str::<serde_json::Value>(&reply.body).unwrap()["runId"].as_str().unwrap().to_string();
    mark_remote(&app, &id, "kim");
    std::fs::write(app.data.join("runs").join(&id).join("workspace").join("README.md"), "바뀜\n").unwrap();

    let (text, error) = tool_text(&mcp_call(&app, &token, "get_changes", serde_json::json!({ "run_id": id })).await);
    assert!(!error, "{text}");
    assert!(text.contains(&format!("결과 브랜치: nexus/{id}")), "{text}");
    assert!(text.contains("M README.md") && text.contains("+바뀜"), "{text}");
    let shown = source.to_string_lossy();
    assert!(!text.contains(&*shown) && !text.contains(&shown.replace('\\', "/")), "{text}");
    assert_no_local_paths(&app, &text);
    let (text, _) = tool_text(&mcp_call(&app, &token, "get_run", serde_json::json!({ "run_id": id })).await);
    assert!(text.contains(&format!("저장소 연결: 결과 브랜치 nexus/{id}")), "{text}");
    assert!(!text.contains(&*shown) && !text.contains(&shown.replace('\\', "/")), "{text}");

    // 원본 저장소가 remote.toml 의 프로젝트가 아니어도(프로젝트에서 빠졌어도) 파일 내용과 목록에 그 경로가 나오지 않는다.
    let workspace = app.data.join("runs").join(&id).join("workspace");
    std::fs::write(workspace.join("notes.txt"), format!("원본: {shown}\n다른 표기: {}\n", shown.replace('\\', "/"))).unwrap();
    let (text, error) = tool_text(&mcp_call(&app, &token, "read_file", serde_json::json!({ "run_id": id, "path": "notes.txt" })).await);
    assert!(!error, "{text}");
    assert!(text.contains("원본: <이 PC 의 경로>") && text.contains("다른 표기: <이 PC 의 경로>"), "{text}");
    assert!(!text.contains(&*shown) && !text.contains(&shown.replace('\\', "/")), "{text}");
    let (text, error) = tool_text(&mcp_call(&app, &token, "list_files", serde_json::json!({ "run_id": id })).await);
    assert!(!error && text.contains("notes.txt"), "{text}");
    assert!(!text.contains(&*shown) && !text.contains(&shown.replace('\\', "/")), "{text}");

    app.built.control.shutdown().await;
}
