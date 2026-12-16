//! 원격 접속 시험(`remote.rs`, `remote_publish.rs`)이 함께 쓰는 도우미: 시험 서버, OAuth 로 토큰 받기, 쿠키 브라우저, MCP 호출, 실행 만들기.

#![allow(dead_code)] // 시험 파일마다 쓰는 도우미가 다르다.

pub use std::path::{Path, PathBuf};

pub use axum::body::Body;
pub use axum::http::{Request, StatusCode};
pub use axum::Router;
use nexus_server::{build_all, AppConfig, Built};
use tower::ServiceExt as _;

/// 시험에 쓰는 공개 주소와, 그 주소로 부를 때의 `Host`
pub const PUBLIC_URL: &str = "http://127.0.0.1:4788";
pub const PUBLIC_HOST: &str = "127.0.0.1:4788";
pub const LOCAL_HOST: &str = "127.0.0.1:4777";
/// 로컬 라우터의 Studio 폴백이 내주는 화면
pub const STUDIO_PAGE: &str = "<!doctype html><title>studio-fallback</title>";

/// 켜진 원격 설정
pub fn remote_toml() -> String {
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

pub fn copy_dir(from: &Path, to: &Path) {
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
pub const REDIRECT: &str = "http://127.0.0.1:9/cb";
pub const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
pub const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
pub const NEW_PASSWORD: &str = "correct horse battery staple";

pub struct Reply {
    pub status: StatusCode,
    pub headers: axum::http::HeaderMap,
    pub body: String,
}

impl Reply {
    pub fn location(&self) -> String {
        assert_eq!(self.status, StatusCode::SEE_OTHER, "{}", self.body);
        self.headers.get("location").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string()
    }
}

pub async fn send_request(app: &Router, request: Request<Body>) -> Reply {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024).await.unwrap();
    Reply { status, headers, body: String::from_utf8_lossy(&bytes).into_owned() }
}

/// `application/x-www-form-urlencoded` 로 만든다(영문·숫자·`-._~` 밖은 모두 %XX).
pub fn encode(pairs: &[(&str, &str)]) -> String {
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

pub fn decode(text: &str) -> String {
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

pub fn unescape(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

/// 페이지의 숨은 칸(이름, 값). 같은 이름은 처음 것만.
pub fn hidden_fields(html: &str) -> Vec<(String, String)> {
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
pub struct Browser {
    pub jar: std::collections::HashMap<String, String>,
}

impl Browser {
    pub fn build(&self, method: &str, uri: &str) -> axum::http::request::Builder {
        let mut builder = Request::builder().method(method).uri(uri).header("host", PUBLIC_HOST);
        if !self.jar.is_empty() {
            let cookies: Vec<String> = self.jar.iter().map(|(k, v)| format!("{k}={v}")).collect();
            builder = builder.header("cookie", cookies.join("; "));
        }
        builder
    }

    pub fn keep(&mut self, reply: &Reply) {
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

    pub async fn get(&mut self, app: &Router, uri: &str) -> Reply {
        let reply = send_request(app, self.build("GET", uri).body(Body::empty()).unwrap()).await;
        self.keep(&reply);
        reply
    }

    /// 페이지의 숨은 칸에 `extra` 를 더해 보낸다.
    pub async fn submit(&mut self, app: &Router, uri: &str, page: &str, extra: &[(&str, &str)]) -> Reply {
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

pub fn totp_now(secret: &str) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    authgate::accounts::totp_code(secret, now / 30).unwrap()
}

/// 계정을 만들고(관리 함수), 그 계정으로 OAuth 흐름(등록 → 첫 로그인과 계정 설정 → 동의 → 코드 + PKCE 교환)을
/// 공개 라우터에서 끝까지 거쳐 진짜 액세스 토큰을 받는다. 이름은 `이름-<account_id>` 다.
pub async fn token_for(app: &RemoteApp, account_id: &str, role: &str) -> String {
    token_and_browser(app, account_id, role).await.0
}

/// `token_for` 와 같고, 그 흐름에서 로그인을 마친 브라우저(세션 쿠키)도 돌려준다.
/// TOTP 코드는 한 번만 받으므로 같은 계정으로 곧바로 다시 로그인하지 않고 이 브라우저를 쓴다.
pub async fn token_and_browser(app: &RemoteApp, account_id: &str, role: &str) -> (String, Browser) {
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
    let token = serde_json::from_str::<serde_json::Value>(&reply.body).unwrap()["access_token"].as_str().unwrap().to_string();
    (token, browser)
}

// ---- MCP ----

pub const PROTOCOL: &str = "2025-06-18";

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
pub fn assert_no_local_paths(app: &RemoteApp, text: &str) {
    for path in [&app.data, &app.root] {
        let shown = path.to_string_lossy();
        assert!(!text.contains(&*shown), "로컬 경로가 보인다: {text}");
        assert!(!text.contains(&shown.replace('\\', "/")), "로컬 경로가 보인다: {text}");
    }
}

pub fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().expect("git 이 설치돼 있어야 한다");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

// ---- 실행 도구 ----

/// 도구 결과의 `키: 값` 줄의 값
pub fn field(text: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}: ");
    text.lines().find_map(|line| line.strip_prefix(&prefix)).map(|value| value.trim().to_string())
}

/// 시뮬레이션 SOP 의 인자
pub fn sop_args(goal: &str) -> serde_json::Value {
    serde_json::json!({ "sop_id": "fullstack-feature", "goal": goal })
}

/// 원격으로 SOP 를 시작해 실행 id 를 돌려준다. 거절되면 시험이 실패한다.
pub async fn start_remote_sop(app: &RemoteApp, token: &str, args: serde_json::Value) -> (String, String) {
    let (text, error) = tool_text(&mcp_call(app, token, "start_sop", args).await);
    assert!(!error, "{text}");
    let id = field(&text, "run_id").unwrap_or_else(|| panic!("run_id 가 있어야 한다: {text}"));
    (id, text)
}

/// `get_run` 을 기다리기와 이어 읽기로 되풀이해 상태가 `wanted` 가 될 때의 결과를 돌려준다.
pub async fn until_status(app: &RemoteApp, token: &str, id: &str, wanted: &str) -> String {
    let mut next = 0u64;
    for _ in 0..200 {
        let args = serde_json::json!({ "run_id": id, "after_seq": next, "wait_seconds": 5 });
        let (text, error) = tool_text(&mcp_call(app, token, "get_run", args).await);
        assert!(!error, "{text}");
        if field(&text, "status").as_deref() == Some(wanted) {
            return text;
        }
        next = field(&text, "next_seq").and_then(|v| v.parse().ok()).unwrap_or_else(|| panic!("next_seq: {text}"));
    }
    panic!("{id} 가 {wanted} 가 되지 않았다");
}

/// 실행 기록 폴더의 수(실행이 생겼는지 보는 데 쓴다)
pub fn run_count(app: &RemoteApp) -> usize {
    std::fs::read_dir(app.data.join("runs")).map(|dir| dir.count()).unwrap_or(0)
}

pub fn snapshot_of(app: &RemoteApp, id: &str) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(app.data.join("runs").join(id).join("run.json")).unwrap()).unwrap()
}

pub fn audit_of(app: &RemoteApp, id: &str) -> Vec<serde_json::Value> {
    let text = std::fs::read_to_string(app.data.join("runs").join(id).join("audit.jsonl")).unwrap_or_default();
    text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

/// 설치된 것처럼 보이는 시험 엔진(`node -e 0`). 답이 비어 지시는 곧 실패로 끝난다.
pub fn add_echo_engine(app: &RemoteApp) {
    let path = app.root.join("engines.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{text}\n[[engine]]\nid = \"echo\"\nname = \"Echo\"\ncommand = \"node -e 0\"\n")).unwrap();
}

pub async fn start_remote_chat(app: &RemoteApp, token: &str) -> String {
    let (text, error) = tool_text(&mcp_call(app, token, "start_chat", serde_json::json!({ "engine": "echo" })).await);
    assert!(!error, "{text}");
    field(&text, "run_id").unwrap_or_else(|| panic!("run_id 가 있어야 한다: {text}"))
}

/// 커밋 하나가 있는 git 저장소
pub fn make_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.name", "Tester"]);
    git(dir, &["config", "user.email", "t@example.com"]);
    std::fs::write(dir.join("README.md"), "처음\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
}

pub fn branches(dir: &Path) -> String {
    let out = std::process::Command::new("git").arg("-C").arg(dir).args(["branch", "--list"]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub fn harness_json(config: &nexus_core::config::HarnessConfig) -> serde_json::Value {
    serde_json::to_value(config).unwrap()
}

// ---- 승인 페이지 ----

pub fn approve_path(id: &str) -> String {
    format!("/approve/{id}")
}

/// 원격으로 SOP 를 시작해 승인 대기까지 간 실행의 id
pub async fn waiting_run(app: &RemoteApp, token: &str, args: serde_json::Value) -> String {
    let (id, _) = start_remote_sop(app, token, args).await;
    until_status(app, token, &id, "waiting_approval").await;
    id
}

/// 승인 페이지를 연다. 200 이어야 한다.
pub async fn open_page(browser: &mut Browser, app: &RemoteApp, id: &str) -> Reply {
    let page = browser.get(&app.public(), &approve_path(id)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    page
}

/// `get_run` 의 지금 상태(기다리지 않는다)
pub async fn status_now(app: &RemoteApp, token: &str, id: &str) -> String {
    let (text, error) = tool_text(&mcp_call(app, token, "get_run", serde_json::json!({ "run_id": id, "wait_seconds": 0 })).await);
    assert!(!error, "{text}");
    field(&text, "status").unwrap()
}

/// 폼 본문을 그대로 보낸다(브라우저의 쿠키를 붙이지 않는다).
pub async fn post_form(app: &RemoteApp, uri: &str, headers: &[(&str, &str)], pairs: &[(&str, &str)]) -> Reply {
    let mut request = Request::post(uri).header("host", PUBLIC_HOST).header("content-type", "application/x-www-form-urlencoded");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    send_request(&app.public(), request.body(Body::from(encode(pairs))).unwrap()).await
}
