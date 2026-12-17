//! 작은 axum 앱에 붙인 전체 흐름: 클라이언트 등록, 로그인, 계정 설정, 동의, 토큰, 세션.
//!
//! 브라우저 대신 쿠키 하나를 손으로 들고 다니고, redirect 도 손으로 따라간다.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use authgate::accounts::totp_code;
use authgate::secret::Clock;
use authgate::store::FileStore;
use authgate::{escape, Config, Gate, Identity, Session};
use axum::body::{to_bytes, Body};
use axum::extract::State;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use serde_json::Value;
use tower::ServiceExt;

const PUBLIC: &str = "https://h.example";
const HOST: &str = "h.example";
const REDIRECT: &str = "https://app.example/cb";
const RESOURCE: &str = "https://h.example/mcp";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const STATE: &str = "s t&a=t/e é";
const NEW_PASSWORD: &str = "correct horse battery staple";
const COOKIE: &str = "__Host-authgate_session";
const LOGIN_COOKIE: &str = "__Host-authgate_login";
const CSP: &str = "default-src 'none'; style-src 'self'; form-action 'self'; \
                   frame-ancestors 'none'; base-uri 'none'";
const START: u64 = 1_700_000_010;

/// 손으로 옮기는 시계.
struct TestClock(AtomicU64);

impl Clock for TestClock {
    fn now(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

impl TestClock {
    fn advance(&self, secs: u64) {
        self.0.fetch_add(secs, Ordering::SeqCst);
    }

    fn step(&self) -> u64 {
        self.now() / 30
    }
}

fn config(dir: &Path) -> Config {
    Config {
        app_name: "데모".into(),
        public_url: PUBLIC.into(),
        resource_path: "/mcp".into(),
        data_dir: dir.to_path_buf(),
        scopes: vec![
            ("demo:read".into(), "목록 읽기".into()),
            ("demo:run".into(), "작업 시작".into()),
        ],
        roles: vec![
            ("member".into(), vec!["demo:read".into(), "demo:run".into()]),
            ("viewer".into(), vec!["demo:read".into()]),
        ],
        ..Default::default()
    }
}

fn open(dir: &Path, clock: &Arc<TestClock>) -> Gate {
    let store = Arc::new(FileStore::new(dir).unwrap());
    Gate::open_with(config(dir), store, clock.clone()).unwrap()
}

/// 앱의 페이지: 세션으로만 연다.
async fn private(State(gate): State<Gate>, session: Session) -> Response {
    let body = format!("<p>{} 님</p>", escape(&session.account.name));
    gate.page("비공개", &body)
}

/// 게이트를 붙인 앱. `guarded` 면 `host_guard` 를 씌운다.
fn app(gate: &Gate, guarded: bool) -> Router {
    let whoami = |Extension(id): Extension<Identity>| async move { id.account_id };
    let api = Router::new().route("/api/whoami", get(whoami));
    let pages = Router::new().route("/private", get(private)).with_state(gate.clone());
    let app = Router::new().merge(gate.router()).merge(gate.protect(api)).merge(pages);
    if guarded {
        gate.host_guard(app)
    } else {
        app
    }
}

struct World {
    dir: tempfile::TempDir,
    clock: Arc<TestClock>,
    gate: Gate,
    app: Router,
    temporary: String,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock(AtomicU64::new(START)));
    let gate = open(dir.path(), &clock);
    let temporary = gate.admin().add_account("kim", "김", "kim@h.example", "member").unwrap();
    let app = app(&gate, true);
    World { dir, clock, gate, app, temporary }
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default()
    }

    fn location(&self) -> String {
        assert_eq!(self.status, StatusCode::SEE_OTHER, "{}", self.body);
        self.header("location").to_string()
    }
}

async fn send(app: &Router, request: Request<Body>) -> Reply {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    Reply { status, headers, body: String::from_utf8(bytes.to_vec()).unwrap() }
}

fn encode(pairs: &[(&str, &str)]) -> String {
    serde_urlencoded::to_string(pairs).unwrap()
}

fn decode(query: &str) -> HashMap<String, String> {
    serde_urlencoded::from_str::<Vec<(String, String)>>(query).unwrap().into_iter().collect()
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// 페이지의 숨은 칸들(이름, 값). 폼이 여럿이면 같은 이름은 처음 것만.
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

fn hidden(html: &str, name: &str) -> String {
    let fields = hidden_fields(html);
    let found = fields.into_iter().find(|(n, _)| n == name);
    found.unwrap_or_else(|| panic!("{name} 칸이 없다: {html}")).1
}

/// 페이지에 보인 TOTP 비밀키.
fn secret_of(html: &str) -> String {
    let after = html.split_once("secret=").expect("otpauth 주소가 없다").1;
    after.chars().take_while(|c| c.is_ascii_uppercase() || ('2'..='7').contains(c)).collect()
}

/// 동의 뒤의 이동 페이지가 가리키는 주소.
fn leave_target(html: &str) -> String {
    let after = html.split_once(r#"http-equiv="refresh" content="0;url="#).expect("이동 페이지가 아니다").1;
    unescape(after.split_once('"').unwrap().0)
}

/// 쿠키 통을 손으로 들고 다니는 브라우저.
#[derive(Default)]
struct Browser {
    jar: HashMap<String, String>,
    /// 마지막으로 받은 세션 쿠키의 `Set-Cookie` 그대로.
    last_set_cookie: Option<String>,
}

impl Browser {
    fn with_session(value: &str) -> Self {
        let mut browser = Browser::default();
        browser.jar.insert(COOKIE.into(), value.into());
        browser
    }

    fn session(&self) -> Option<String> {
        self.jar.get(COOKIE).cloned()
    }

    fn build(&self, method: &str, uri: &str) -> axum::http::request::Builder {
        let mut builder = Request::builder().method(method).uri(uri).header(header::HOST, HOST);
        if !self.jar.is_empty() {
            let cookies: Vec<String> = self.jar.iter().map(|(k, v)| format!("{k}={v}")).collect();
            builder = builder.header(header::COOKIE, cookies.join("; "));
        }
        builder
    }

    fn keep(&mut self, reply: &Reply) {
        for set in reply.headers.get_all(header::SET_COOKIE) {
            let set = set.to_str().unwrap().to_string();
            let (name, value) = set.split(';').next().unwrap().split_once('=').unwrap();
            if set.contains("Max-Age=0") {
                self.jar.remove(name);
            } else {
                self.jar.insert(name.to_string(), value.to_string());
            }
            if name == COOKIE {
                self.last_set_cookie = Some(set.clone());
            }
        }
    }

    async fn get(&mut self, app: &Router, uri: &str) -> Reply {
        let reply = send(app, self.build("GET", uri).body(Body::empty()).unwrap()).await;
        self.keep(&reply);
        reply
    }

    async fn post_with(
        &mut self,
        app: &Router,
        uri: &str,
        form: &[(String, String)],
        origin: Option<&str>,
    ) -> Reply {
        let mut builder =
            self.build("POST", uri).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(origin) = origin {
            builder = builder.header(header::ORIGIN, origin);
        }
        let body = serde_urlencoded::to_string(form).unwrap();
        let reply = send(app, builder.body(Body::from(body)).unwrap()).await;
        self.keep(&reply);
        reply
    }

    async fn post(&mut self, app: &Router, uri: &str, form: &[(String, String)]) -> Reply {
        self.post_with(app, uri, form, Some(PUBLIC)).await
    }
}

/// 페이지의 숨은 칸에 `extra` 를 더한 폼.
fn form_of(html: &str, extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut form = hidden_fields(html);
    form.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    form
}

fn login_path(next: &str) -> String {
    format!("/login?{}", encode(&[("next", next)]))
}

async fn register(app: &Router, name: &str) -> String {
    let body = serde_json::json!({ "client_name": name, "redirect_uris": [REDIRECT] }).to_string();
    let request = Request::post("/oauth/register")
        .header(header::HOST, HOST)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap();
    let reply = send(app, request).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
    let json: Value = serde_json::from_str(&reply.body).unwrap();
    json["client_id"].as_str().unwrap().to_string()
}

fn authorize_path(client_id: &str) -> String {
    let query = encode(&[
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", REDIRECT),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("state", STATE),
        ("resource", RESOURCE),
    ]);
    format!("/oauth/authorize?{query}")
}

/// 임시 비밀번호로 처음 로그인해 비밀번호를 바꾸고 TOTP 를 등록한다. 마지막 303 과 비밀키.
async fn first_login(w: &World, b: &mut Browser, next: &str) -> (Reply, String) {
    let page = b.get(&w.app, &login_path(next)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(!hidden(&page.body, "csrf").is_empty());
    let form = form_of(&page.body, &[("id", "kim"), ("password", &w.temporary)]);
    let reply = b.post(&w.app, "/login", &form).await;
    let location = reply.location();
    assert!(location.starts_with("/account?"), "{location}");
    assert!(!reply.body.contains(&w.temporary));

    let page = b.get(&w.app, &location).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(page.body.contains(r#"name="new_password""#), "{}", page.body);
    let form = form_of(
        &page.body,
        &[("new_password", NEW_PASSWORD), ("confirm_password", NEW_PASSWORD)],
    );
    let reply = b.post(&w.app, "/account", &form).await;
    let location = reply.location();
    assert!(location.starts_with("/account?"), "{location}");

    let page = b.get(&w.app, &location).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    let secret = secret_of(&page.body);
    assert_eq!(secret.len(), 32);
    assert!(page.body.contains("issuer=%EB%8D%B0%EB%AA%A8"), "{}", page.body);
    let code = totp_code(&secret, w.clock.step()).unwrap();
    let reply = b.post(&w.app, "/account", &form_of(&page.body, &[("code", &code)])).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    (reply, secret)
}

/// 설정을 마친 계정으로 다시 로그인한다. 마지막 303.
async fn login(w: &World, app: &Router, b: &mut Browser, secret: &str, next: &str) -> Reply {
    w.clock.advance(30);
    let page = b.get(app, &login_path(next)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    let form = form_of(&page.body, &[("id", "kim"), ("password", NEW_PASSWORD)]);
    let location = b.post(app, "/login", &form).await.location();
    assert!(location.starts_with("/login/totp?"), "{location}");
    let page = b.get(app, &location).await;
    let code = totp_code(secret, w.clock.step()).unwrap();
    let reply = b.post(app, "/login/totp", &form_of(&page.body, &[("code", &code)])).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    reply
}

/// 동의 화면에서 허용을 누르고 redirect 의 `code` 를 받는다.
async fn consent(app: &Router, b: &mut Browser, path: &str) -> String {
    let page = b.get(app, path).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    let done = b.post(app, "/oauth/authorize", &form_of(&page.body, &[("decision", "allow")])).await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.body);
    let target = leave_target(&done.body);
    let (base, query) = target.split_once('?').unwrap();
    assert_eq!(base, REDIRECT);
    let params = decode(query);
    assert_eq!(params["state"], STATE);
    params["code"].clone()
}

struct Tokens {
    access: String,
    refresh: String,
}

async fn token_request(app: &Router, form: &[(&str, &str)]) -> Reply {
    let request = Request::post("/oauth/token")
        .header(header::HOST, HOST)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(encode(form)))
        .unwrap();
    send(app, request).await
}

async fn exchange(app: &Router, code: &str, client_id: &str) -> Tokens {
    let reply = token_request(
        app,
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", REDIRECT),
            ("client_id", client_id),
            ("code_verifier", VERIFIER),
            ("resource", RESOURCE),
        ],
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let json: Value = serde_json::from_str(&reply.body).unwrap();
    Tokens {
        access: json["access_token"].as_str().unwrap().to_string(),
        refresh: json["refresh_token"].as_str().unwrap().to_string(),
    }
}

async fn refresh(app: &Router, refresh_token: &str, client_id: &str) -> Reply {
    let form =
        [("grant_type", "refresh_token"), ("refresh_token", refresh_token), ("client_id", client_id)];
    token_request(app, &form).await
}

async fn whoami(app: &Router, access: &str) -> Reply {
    let request = Request::get("/api/whoami")
        .header(header::HOST, HOST)
        .header(header::AUTHORIZATION, format!("Bearer {access}"))
        .body(Body::empty())
        .unwrap();
    send(app, request).await
}

/// 등록부터 토큰까지 모두 거친 상태.
struct Authorized {
    browser: Browser,
    client_id: String,
    path: String,
    secret: String,
    tokens: Tokens,
    code: String,
}

async fn authorized(w: &World) -> Authorized {
    let client_id = register(&w.app, "테스트 앱").await;
    let path = authorize_path(&client_id);
    let mut browser = Browser::default();
    let first = browser.get(&w.app, &path).await;
    assert_eq!(first.location(), login_path(&path));
    let (done, secret) = first_login(w, &mut browser, &path).await;
    assert_eq!(done.location(), path);
    let code = consent(&w.app, &mut browser, &path).await;
    let tokens = exchange(&w.app, &code, &client_id).await;
    Authorized { browser, client_id, path, secret, tokens, code }
}

/// 페이지 응답의 보안 헤더(스펙 6절의 CSP 그대로).
fn assert_page_headers(reply: &Reply) {
    assert_eq!(reply.header("content-security-policy"), CSP);
    assert_eq!(reply.header("x-content-type-options"), "nosniff");
    assert_eq!(reply.header("referrer-policy"), "same-origin");
    assert_eq!(reply.header("cache-control"), "no-store");
}

/// 데이터 폴더의 모든 파일 내용.
fn data_files(dir: &Path) -> String {
    let mut all = String::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        all.push_str(&std::fs::read_to_string(entry.unwrap().path()).unwrap_or_default());
    }
    all
}

#[tokio::test]
async fn full_flow() {
    let w = world();
    let mut a = authorized(&w).await;

    assert!(!a.browser.jar.contains_key(LOGIN_COOKIE), "로그인 쿠키가 남았다");
    let set_cookie = a.browser.last_set_cookie.clone().unwrap();
    assert!(set_cookie.starts_with(&format!("{COOKIE}=")), "{set_cookie}");
    for part in ["Secure", "HttpOnly", "SameSite=Lax", "Path=/", "Max-Age=28800"] {
        assert!(set_cookie.split("; ").any(|p| p == part), "{part}: {set_cookie}");
    }

    let me = whoami(&w.app, &a.tokens.access).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.body, "kim");

    let page = a.browser.get(&w.app, "/private").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("김 님"));
    assert_eq!(page.header("content-security-policy"), CSP);

    let account = a.browser.get(&w.app, "/account").await;
    assert_eq!(account.status, StatusCode::OK);
    assert!(account.body.contains("kim@h.example"));
    assert!(!account.body.contains("secret="), "등록된 비밀키를 다시 보였다");

    let files = data_files(w.dir.path());
    let cookie = a.browser.session().unwrap();
    for secret in [
        w.temporary.as_str(),
        NEW_PASSWORD,
        cookie.as_str(),
        a.tokens.access.as_str(),
        a.tokens.refresh.as_str(),
        a.code.as_str(),
    ] {
        assert!(!files.contains(secret), "데이터 폴더에 비밀값이 평문으로 있다");
    }

    let logout = a.browser.post(&w.app, "/logout", &form_of(&account.body, &[])).await;
    assert_eq!(logout.location(), "/login");
    assert!(a.browser.session().is_none());
    let mut stale = Browser::with_session(&cookie);
    assert_eq!(stale.get(&w.app, "/private").await.location(), login_path("/private"));
}

#[tokio::test]
async fn restart_loses_sessions_but_keeps_tokens() {
    let w = world();
    let mut a = authorized(&w).await;

    let gate = open(w.dir.path(), &w.clock);
    let app = app(&gate, true);
    let reply = a.browser.get(&app, &a.path).await;
    let location = reply.location();
    let (base, query) = location.split_once('?').unwrap();
    assert_eq!(base, "/login");
    assert_eq!(decode(query)["next"], a.path);
    assert_eq!(a.browser.get(&app, "/private").await.location(), login_path("/private"));

    let me = whoami(&app, &a.tokens.access).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.body, "kim");
    let renewed = refresh(&app, &a.tokens.refresh, &a.client_id).await;
    assert_eq!(renewed.status, StatusCode::OK, "{}", renewed.body);

    let back = login(&w, &app, &mut a.browser, &a.secret, &a.path).await;
    assert_eq!(back.location(), a.path);
    let code = consent(&app, &mut a.browser, &a.path).await;
    let tokens = exchange(&app, &code, &a.client_id).await;
    assert_eq!(whoami(&app, &tokens.access).await.body, "kim");
}

#[tokio::test]
async fn csrf_and_origin() {
    let w = world();
    let mut a = authorized(&w).await;
    let without = |form: Vec<(String, String)>| -> Vec<(String, String)> {
        form.into_iter().filter(|(k, _)| k != "csrf").collect()
    };

    let consent_page = a.browser.get(&w.app, &a.path).await;
    let form = form_of(&consent_page.body, &[("decision", "allow")]);
    let reply = a.browser.post(&w.app, "/oauth/authorize", &without(form.clone())).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert!(!reply.body.contains("code="));

    let account = a.browser.get(&w.app, "/account").await;
    let change = form_of(
        &account.body,
        &[
            ("current_password", NEW_PASSWORD),
            ("new_password", "another long password"),
            ("confirm_password", "another long password"),
        ],
    );
    let reply = a.browser.post(&w.app, "/account", &without(change.clone())).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    let mut wrong = change.clone();
    wrong.retain(|(k, _)| k != "csrf");
    wrong.push(("csrf".into(), "x".repeat(43)));
    assert_eq!(a.browser.post(&w.app, "/account", &wrong).await.status, StatusCode::FORBIDDEN);
    let reply = a.browser.post(&w.app, "/logout", &[]).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);

    // host_guard 가 없는 앱에서도 페이지가 Origin 을 본다.
    let bare = app(&w.gate, false);
    for origin in ["https://evil.example", "null", "http://h.example"] {
        let reply = a.browser.post_with(&bare, "/account", &change, Some(origin)).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{origin}");
        let reply = a.browser.post_with(&bare, "/oauth/authorize", &form, Some(origin)).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{origin}");
    }
    let reply = a.browser.post_with(&bare, "/oauth/authorize", &form, None).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);

    let request = Request::get("/private")
        .header(header::HOST, HOST)
        .header(header::AUTHORIZATION, format!("Bearer {}", a.tokens.access))
        .body(Body::empty())
        .unwrap();
    let reply = send(&w.app, request).await;
    assert_eq!(reply.location(), "/login?next=%2Fprivate");
}

#[tokio::test]
async fn open_redirect_is_refused() {
    let w = world();
    let mut b = Browser::default();
    let (done, secret) = first_login(&w, &mut b, "https://evil.example").await;
    assert_eq!(done.location(), "/account");

    for bad in ["https://evil.example", "//evil.example", "/\\evil.example", "/\t/evil.example"] {
        assert_eq!(b.get(&w.app, &login_path(bad)).await.location(), "/account", "{bad:?}");
    }
    let page = b.get(&w.app, "/account").await;
    b.post(&w.app, "/logout", &form_of(&page.body, &[])).await;
    let done = login(&w, &w.app, &mut b, &secret, "//evil.example").await;
    assert_eq!(done.location(), "/account");
    assert_eq!(b.get(&w.app, &login_path("/private?x=1")).await.location(), "/private?x=1");
}

#[tokio::test]
async fn pages_escape_and_carry_csp() {
    let w = world();
    let client_id = register(&w.app, "<script>x</script>").await;
    let path = authorize_path(&client_id);
    let mut b = Browser::default();

    let login_page = b.get(&w.app, &login_path(&path)).await;
    assert_page_headers(&login_page);
    assert!(!login_page.body.contains("<script"));

    let (done, _) = first_login(&w, &mut b, &path).await;
    assert_eq!(done.location(), path);
    let page = b.get(&w.app, &path).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(page.body.contains("&lt;script&gt;x&lt;/script&gt;"), "{}", page.body);
    assert!(!page.body.contains("<script"), "{}", page.body);
    assert!(page.body.contains("확인되지 않은 이름"));
    assert!(page.body.contains("https://app.example"));
    assert!(page.body.contains("목록 읽기") && page.body.contains("작업 시작"));
    assert_page_headers(&page);

    let deny = b.post(&w.app, "/oauth/authorize", &form_of(&page.body, &[("decision", "deny")])).await;
    assert_eq!(deny.status, StatusCode::OK);
    assert_page_headers(&deny);
    let target = leave_target(&deny.body);
    let params = decode(target.split_once('?').unwrap().1);
    assert_eq!(params["error"], "access_denied");
    assert_eq!(params["state"], STATE);
    assert!(!params.contains_key("code"));

    let css = b.get(&w.app, "/authgate.css").await;
    assert_eq!(css.status, StatusCode::OK);
    assert!(css.header("content-type").starts_with("text/css"));
}

#[tokio::test]
async fn login_is_throttled_per_address() {
    let w = world();
    let mut b = Browser::default();
    let page = b.get(&w.app, "/login").await;
    let attempt = |id: &str, password: &str| form_of(&page.body, &[("id", id), ("password", password)]);

    let unknown = b.post(&w.app, "/login", &attempt("ghost", "wrong password!!")).await;
    assert_eq!(unknown.status, StatusCode::OK);
    assert!(unknown.body.contains("아이디나 비밀번호가 맞지 않습니다"), "{}", unknown.body);
    let wrong = b.post(&w.app, "/login", &attempt("kim", "wrong password!!")).await;
    assert!(wrong.body.contains("아이디나 비밀번호가 맞지 않습니다"));
    assert!(!wrong.body.contains("wrong password!!"), "비밀번호를 페이지에 되돌려 보였다");
    let same_page = |r: &Reply| r.body.replace("ghost", "kim");
    assert_eq!(same_page(&unknown), same_page(&wrong), "없는 아이디와 틀린 비밀번호가 다르게 보인다");
    for _ in 0..3 {
        b.post(&w.app, "/login", &attempt("kim", "wrong password!!")).await;
    }
    let fifth = b.post(&w.app, "/login", &attempt("kim", "wrong password!!")).await;
    assert!(fifth.body.contains("잠겼습니다") && fifth.body.contains("15분"), "{}", fifth.body);
    let locked = b.post(&w.app, "/login", &attempt("kim", &w.temporary)).await;
    assert!(locked.body.contains("잠겼습니다"), "{}", locked.body);

    for n in 0..3 {
        let reply = b.post(&w.app, "/login", &attempt(&format!("ghost{n}"), "nope nope nope")).await;
        assert_eq!(reply.status, StatusCode::OK);
    }
    let eleventh = b.post(&w.app, "/login", &attempt("ghost9", "nope nope nope")).await;
    assert_eq!(eleventh.status, StatusCode::TOO_MANY_REQUESTS);
    assert_page_headers(&eleventh);

    w.clock.advance(60);
    let later = b.post(&w.app, "/login", &attempt("ghost9", "nope nope nope")).await;
    assert_eq!(later.status, StatusCode::OK);
}

#[tokio::test]
async fn disabled_account_loses_session_and_tokens() {
    let w = world();
    let mut a = authorized(&w).await;
    assert_eq!(a.browser.get(&w.app, "/private").await.status, StatusCode::OK);

    w.gate.admin().set_disabled("kim", true).unwrap();
    assert_eq!(a.browser.get(&w.app, "/private").await.location(), login_path("/private"));
    let account = a.browser.get(&w.app, "/account").await;
    assert!(account.location().starts_with("/login"));
    assert_eq!(whoami(&w.app, &a.tokens.access).await.status, StatusCode::UNAUTHORIZED);
    let renewed = refresh(&w.app, &a.tokens.refresh, &a.client_id).await;
    assert_eq!(renewed.status, StatusCode::BAD_REQUEST);
    assert!(renewed.body.contains("invalid_grant"));

    let mut b = Browser::default();
    let page = b.get(&w.app, "/login").await;
    let form = form_of(&page.body, &[("id", "kim"), ("password", NEW_PASSWORD)]);
    let reply = b.post(&w.app, "/login", &form).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(reply.body.contains("아이디나 비밀번호가 맞지 않습니다"));
}

const STALE: &str = "로그인 화면이 오래되었습니다";

#[tokio::test]
async fn login_csrf_is_checked_before_credentials() {
    let w = world();
    let mut b = Browser::default();
    let page = b.get(&w.app, "/login").await;
    assert!(b.jar.contains_key(LOGIN_COOKIE));
    assert!(b.session().is_none(), "로그인 폼만 보았는데 세션이 생겼다");
    let mut other = Browser::default();
    let foreign = hidden(&other.get(&w.app, "/login").await.body, "csrf");
    let wrong = [("id", "kim"), ("password", "wrong password!!")];
    let with_csrf = |csrf: Option<&str>| {
        let mut form: Vec<(String, String)> =
            form_of(&page.body, &wrong).into_iter().filter(|(k, _)| k != "csrf").collect();
        if let Some(csrf) = csrf {
            form.push(("csrf".into(), csrf.into()));
        }
        form
    };

    // 토큰이 없거나, 틀리거나, 다른 브라우저의 것이거나, 로그인 쿠키가 없으면 비밀번호를 보지 않는다.
    let forty_three = "x".repeat(43);
    for csrf in [None, Some(forty_three.as_str()), Some(foreign.as_str())] {
        let reply = b.post(&w.app, "/login", &with_csrf(csrf)).await;
        assert_eq!(reply.status, StatusCode::OK);
        assert!(reply.body.contains(STALE), "{}", reply.body);
        assert!(!reply.body.contains("아이디나 비밀번호"));
        assert!(b.session().is_none());
    }
    let mut cookieless = Browser::default();
    let reply = cookieless.post(&w.app, "/login", &form_of(&page.body, &wrong)).await;
    assert!(reply.body.contains(STALE), "{}", reply.body);

    // 실패 횟수는 그대로라 맞는 토큰으로 틀린 비밀번호를 꼭 다섯 번 내야 잠긴다.
    let page = b.get(&w.app, "/login").await;
    for n in 1..=5 {
        let reply = b.post(&w.app, "/login", &form_of(&page.body, &wrong)).await;
        if n < 5 {
            assert!(reply.body.contains("아이디나 비밀번호가 맞지 않습니다"), "{n}: {}", reply.body);
        } else {
            assert!(reply.body.contains("잠겼습니다"), "{}", reply.body);
        }
    }
}

#[tokio::test]
async fn stale_login_form_after_restart_re_renders() {
    let w = world();
    let mut b = Browser::default();
    let page = b.get(&w.app, "/login").await;

    let gate = open(w.dir.path(), &w.clock);
    let app = app(&gate, true);
    let form = form_of(&page.body, &[("id", "kim"), ("password", &w.temporary)]);
    let reply = b.post(&app, "/login", &form).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(reply.body.contains(STALE), "{}", reply.body);
    assert!(reply.body.contains(r#"action="/login""#));
    assert!(b.session().is_none());

    let form = form_of(&reply.body, &[("id", "kim"), ("password", &w.temporary)]);
    let location = b.post(&app, "/login", &form).await.location();
    assert!(location.starts_with("/account?"), "{location}");
}

fn codes_issued(dir: &Path) -> usize {
    let audit = std::fs::read_to_string(dir.join("audit.jsonl")).unwrap_or_default();
    audit.matches("code_issued").count()
}

/// 로그인을 마치지 않은 세션으로는 앱의 페이지도, 동의도, 코드도 얻지 못한다.
async fn assert_pending_is_inert(w: &World, b: &mut Browser, path: &str, client_id: &str, csrf: &str) {
    let before = codes_issued(w.dir.path());
    assert_eq!(b.get(&w.app, "/private").await.location(), login_path("/private"));
    let reply = b.get(&w.app, path).await;
    assert_eq!(reply.location(), login_path(path));
    let form: Vec<(String, String)> = [
        ("csrf", csrf),
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", REDIRECT),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("state", STATE),
        ("resource", RESOURCE),
        ("decision", "allow"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let reply = b.post(&w.app, "/oauth/authorize", &form).await;
    assert!(reply.location().starts_with("/login?"));
    assert!(!reply.body.contains("code="));
    assert_eq!(codes_issued(w.dir.path()), before, "로그인 중 세션으로 코드가 나갔다");
}

#[tokio::test]
async fn pending_sessions_reach_nothing_but_login_steps() {
    let w = world();
    let client_id = register(&w.app, "앱").await;
    let path = authorize_path(&client_id);

    // 비밀번호만 맞힌 세션(TOTP 남음).
    let mut b = Browser::default();
    let (_, secret) = first_login(&w, &mut b, "/account").await;
    let page = b.get(&w.app, "/account").await;
    b.post(&w.app, "/logout", &form_of(&page.body, &[])).await;
    w.clock.advance(30);
    let page = b.get(&w.app, &login_path(&path)).await;
    let form = form_of(&page.body, &[("id", "kim"), ("password", NEW_PASSWORD)]);
    let location = b.post(&w.app, "/login", &form).await.location();
    assert!(location.starts_with("/login/totp?"), "{location}");
    let totp_page = b.get(&w.app, &location).await;
    let csrf = hidden(&totp_page.body, "csrf");
    assert_pending_is_inert(&w, &mut b, &path, &client_id, &csrf).await;
    let code = totp_code(&secret, w.clock.step()).unwrap();
    let reply = b.post(&w.app, "/login/totp", &form_of(&totp_page.body, &[("code", &code)])).await;
    assert_eq!(reply.location(), path);

    // 처음 설정 중인 세션(비밀번호는 바꿨고 TOTP 등록이 남음).
    let temporary = w.gate.admin().add_account("lee", "이", "lee@h.example", "member").unwrap();
    let mut c = Browser::default();
    let page = c.get(&w.app, &login_path(&path)).await;
    let form = form_of(&page.body, &[("id", "lee"), ("password", &temporary)]);
    let location = c.post(&w.app, "/login", &form).await.location();
    let page = c.get(&w.app, &location).await;
    let form = form_of(
        &page.body,
        &[("new_password", NEW_PASSWORD), ("confirm_password", NEW_PASSWORD)],
    );
    let location = c.post(&w.app, "/account", &form).await.location();
    let page = c.get(&w.app, &location).await;
    assert!(page.body.contains("secret="), "TOTP 등록 화면이 아니다: {}", page.body);
    let csrf = hidden(&page.body, "csrf");
    assert_pending_is_inert(&w, &mut c, &path, &client_id, &csrf).await;
}

#[tokio::test]
async fn admin_password_reset_keeps_totp_and_forces_change() {
    let w = world();
    let mut b = Browser::default();
    let (_, secret) = first_login(&w, &mut b, "/account").await;
    let page = b.get(&w.app, "/account").await;
    b.post(&w.app, "/logout", &form_of(&page.body, &[])).await;
    let temporary = w.gate.admin().reset_password("kim").unwrap();
    let kim = |w: &World| w.gate.admin().accounts().unwrap().into_iter().find(|a| a.id == "kim").unwrap();

    w.clock.advance(30);
    let page = b.get(&w.app, "/login").await;
    let form = form_of(&page.body, &[("id", "kim"), ("password", &temporary)]);
    let location = b.post(&w.app, "/login", &form).await.location();
    assert!(location.starts_with("/login/totp?"), "TOTP 를 묻지 않았다: {location}");

    // TOTP 를 건너뛰고 바로 비밀번호를 바꾸려 하면 TOTP 로 돌려보낸다.
    assert!(b.get(&w.app, "/account").await.location().starts_with("/login/totp?"));
    let totp_page = b.get(&w.app, &location).await;
    let sneak = form_of(
        &totp_page.body,
        &[("new_password", "sneaky new password"), ("confirm_password", "sneaky new password")],
    );
    assert!(b.post(&w.app, "/account", &sneak).await.location().starts_with("/login/totp?"));
    assert!(kim(&w).must_change_password, "TOTP 없이 비밀번호가 바뀌었다");
    assert_eq!(b.get(&w.app, "/private").await.location(), login_path("/private"));

    let code = totp_code(&secret, w.clock.step()).unwrap();
    let reply = b.post(&w.app, "/login/totp", &form_of(&totp_page.body, &[("code", &code)])).await;
    let location = reply.location();
    assert!(location.starts_with("/account?"), "{location}");
    let page = b.get(&w.app, &location).await;
    assert!(page.body.contains(r#"name="new_password""#), "{}", page.body);
    assert!(!page.body.contains("current_password"));
    assert!(!page.body.contains("secret="), "TOTP 등록을 다시 권했다");
    assert_eq!(b.get(&w.app, "/private").await.location(), login_path("/private"));

    let new = "brand new password 2";
    let form = form_of(&page.body, &[("new_password", new), ("confirm_password", new)]);
    assert_eq!(b.post(&w.app, "/account", &form).await.location(), "/account");
    assert_eq!(b.get(&w.app, "/private").await.status, StatusCode::OK);
    let after = kim(&w);
    assert!(after.has_totp && !after.must_change_password);
}

/// 감사 기록(`audit.jsonl`)의 줄들.
fn audit_lines(dir: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(dir.join("audit.jsonl")).unwrap_or_default();
    text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

/// 그 종류의 감사 기록들.
fn audit_of<'a>(lines: &'a [Value], kind: &str) -> Vec<&'a Value> {
    lines.iter().filter(|line| line["kind"] == kind).collect()
}

#[tokio::test]
async fn audit_records_logins_lockout_and_consent_without_secrets() {
    let w = world();
    let mut a = authorized(&w).await;
    let lines = audit_lines(w.dir.path());
    // 처음 설정까지 마친 때 로그인 성공을 한 번 적고, 동의를 적는다. 접속 주소가 함께 남는다.
    let signed_in = audit_of(&lines, "login_succeeded");
    assert_eq!(signed_in.len(), 1, "{lines:?}");
    assert_eq!(signed_in[0]["account_id"], "kim");
    assert_eq!(signed_in[0]["addr"], "unknown");
    let granted = audit_of(&lines, "consent_granted");
    assert_eq!(granted.len(), 1, "{lines:?}");
    assert_eq!((&granted[0]["account_id"], &granted[0]["client_id"]), (&"kim".into(), &a.client_id.clone().into()));
    assert!(granted[0]["addr"].is_string());

    // 동의 거부
    let other = register(&w.app, "다른 앱").await;
    let page = a.browser.get(&w.app, &authorize_path(&other)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    let denied = a.browser.post(&w.app, "/oauth/authorize", &form_of(&page.body, &[("decision", "deny")])).await;
    assert!(leave_target(&denied.body).contains("error=access_denied"));
    let lines = audit_lines(w.dir.path());
    let denied = audit_of(&lines, "consent_denied");
    assert_eq!(denied.len(), 1, "{lines:?}");
    assert_eq!((&denied[0]["account_id"], &denied[0]["client_id"]), (&"kim".into(), &other.clone().into()));

    // 틀린 비밀번호, 없는 아이디(받은 글은 적지 않는다), 틀린 TOTP
    const WRONG: &str = "wrong password typed";
    const TYPED_ID: &str = "my-password-in-the-id-field";
    let mut b = Browser::default();
    let page = b.get(&w.app, "/login").await;
    let attempt = |id: &str, password: &str| form_of(&page.body, &[("id", id), ("password", password)]);
    b.post(&w.app, "/login", &attempt("kim", WRONG)).await;
    b.post(&w.app, "/login", &attempt(TYPED_ID, WRONG)).await;
    w.clock.advance(30);
    let location = b.post(&w.app, "/login", &attempt("kim", NEW_PASSWORD)).await.location();
    let totp_page = b.get(&w.app, &location).await;
    let good = totp_code(&a.secret, w.clock.step()).unwrap();
    let bad = format!("{:06}", (good.parse::<u32>().unwrap() + 1) % 1_000_000);
    let reply = b.post(&w.app, "/login/totp", &form_of(&totp_page.body, &[("code", &bad)])).await;
    assert!(reply.body.contains("코드가 맞지 않습니다"), "{}", reply.body);
    let lines = audit_lines(w.dir.path());
    let failed: Vec<(Value, Value)> =
        audit_of(&lines, "login_failed").iter().map(|l| (l["account_id"].clone(), l["detail"].clone())).collect();
    assert_eq!(
        failed,
        [
            ("kim".into(), "password".into()),
            (Value::Null, "unknown_account".into()),
            ("kim".into(), "totp".into()),
        ]
    );
    assert!(audit_of(&lines, "login_failed").iter().all(|l| l["addr"].is_string()));
    assert_eq!(audit_of(&lines, "login_succeeded").len(), 1, "비밀번호만 맞힌 것은 로그인 성공이 아니다");

    // 연속 다섯 번째 실패가 잠금을 한 번 적고, 잠긴 동안의 거절은 적지 않는다.
    w.clock.advance(60);
    let mut b = Browser::default();
    let page = b.get(&w.app, "/login").await;
    let attempt = |password: &str| form_of(&page.body, &[("id", "kim"), ("password", password)]);
    for _ in 0..2 {
        b.post(&w.app, "/login", &attempt(WRONG)).await;
    }
    let before = audit_lines(w.dir.path()).len();
    let fifth = b.post(&w.app, "/login", &attempt(WRONG)).await;
    assert!(fifth.body.contains("잠겼습니다"), "{}", fifth.body);
    let lines = audit_lines(w.dir.path());
    assert_eq!(lines.len(), before + 2, "{lines:?}");
    let locked = audit_of(&lines, "login_locked");
    assert_eq!(locked.len(), 1, "{lines:?}");
    assert_eq!((&locked[0]["account_id"], &locked[0]["detail"]), (&"kim".into(), &"password".into()));
    for password in [WRONG, NEW_PASSWORD] {
        let reply = b.post(&w.app, "/login", &attempt(password)).await;
        assert!(reply.body.contains("잠겼습니다"), "{}", reply.body);
    }
    let lines = audit_lines(w.dir.path());
    assert_eq!(lines.len(), before + 2, "잠긴 동안의 거절을 적었다: {lines:?}");

    // 비밀번호, 받은 아이디 글, 코드, 세션·토큰 값은 어디에도 없다.
    let text = std::fs::read_to_string(w.dir.path().join("audit.jsonl")).unwrap();
    let cookie = a.browser.session().unwrap();
    for secret in [
        w.temporary.as_str(),
        NEW_PASSWORD,
        WRONG,
        TYPED_ID,
        cookie.as_str(),
        a.tokens.access.as_str(),
        a.tokens.refresh.as_str(),
        a.code.as_str(),
    ] {
        assert!(!text.contains(secret), "감사 기록에 받은 값이나 비밀값이 있다");
    }
    let strings: Vec<&str> = lines
        .iter()
        .flat_map(|l| l.as_object().unwrap().values())
        .filter_map(Value::as_str)
        .collect();
    for code in [good.as_str(), bad.as_str()] {
        assert!(!strings.iter().any(|s| s.contains(code)), "감사 기록에 TOTP 코드가 있다");
    }
}

#[tokio::test]
async fn throttled_login_attempts_are_not_each_recorded() {
    let w = world();
    let mut b = Browser::default();
    let page = b.get(&w.app, "/login").await;
    let attempt = |n: usize| form_of(&page.body, &[("id", &format!("ghost{n}")), ("password", "nope nope nope")]);
    for n in 0..10 {
        b.post(&w.app, "/login", &attempt(n)).await;
    }
    let before = audit_lines(w.dir.path()).len();
    for n in 10..30 {
        let reply = b.post(&w.app, "/login", &attempt(n)).await;
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    }
    assert_eq!(audit_lines(w.dir.path()).len(), before, "한도로 막힌 시도마다 기록을 남겼다");
}

/// 등록과 첫 로그인, 동의까지 마치고 받은 인가 코드(아직 바꾸지 않았다).
async fn code_before_exchange(w: &World) -> (Browser, String, String, String) {
    let client_id = register(&w.app, "테스트 앱").await;
    let path = authorize_path(&client_id);
    let mut browser = Browser::default();
    let (done, secret) = first_login(w, &mut browser, &path).await;
    assert_eq!(done.location(), path);
    let code = consent(&w.app, &mut browser, &path).await;
    (browser, client_id, secret, code)
}

async fn exchange_reply(app: &Router, code: &str, client_id: &str) -> Reply {
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", REDIRECT),
        ("client_id", client_id),
        ("code_verifier", VERIFIER),
        ("resource", RESOURCE),
    ];
    token_request(app, &form).await
}

#[tokio::test]
async fn disable_then_enable_does_not_revive_old_sessions() {
    let w = world();
    let mut a = authorized(&w).await;
    assert_eq!(a.browser.get(&w.app, "/private").await.status, StatusCode::OK);
    // 멈춘 사이에 아무 요청도 없었어도, 다시 켠 뒤 예전 쿠키는 통하지 않는다.
    w.gate.admin().set_disabled("kim", true).unwrap();
    w.gate.admin().set_disabled("kim", false).unwrap();
    assert_eq!(a.browser.get(&w.app, "/private").await.location(), login_path("/private"));
}

#[tokio::test]
async fn totp_reset_and_reenrolment_drop_the_old_session() {
    let w = world();
    let mut a = authorized(&w).await;
    assert_eq!(a.browser.get(&w.app, "/private").await.status, StatusCode::OK);
    w.gate.admin().reset_totp("kim").unwrap();

    // 다른 브라우저에서 다시 로그인해 새 OTP 를 등록한다.
    w.clock.advance(30);
    let mut b = Browser::default();
    let page = b.get(&w.app, "/login").await;
    let location = b.post(&w.app, "/login", &form_of(&page.body, &[("id", "kim"), ("password", NEW_PASSWORD)])).await.location();
    assert!(location.starts_with("/account?"), "{location}");
    let page = b.get(&w.app, &location).await;
    let secret = secret_of(&page.body);
    let code = totp_code(&secret, w.clock.step()).unwrap();
    let done = b.post(&w.app, "/account", &form_of(&page.body, &[("code", &code)])).await;
    assert_eq!(done.status, StatusCode::SEE_OTHER, "{}", done.body);
    assert_eq!(b.get(&w.app, "/private").await.status, StatusCode::OK);

    // 예전 브라우저의 세션은 다시 로그인해야 한다.
    assert_eq!(a.browser.get(&w.app, "/private").await.location(), login_path("/private"));
}

#[tokio::test]
async fn a_code_issued_before_a_password_reset_gets_no_token() {
    let w = world();
    let (_browser, client_id, _secret, code) = code_before_exchange(&w).await;
    w.gate.admin().reset_password("kim").unwrap();
    let reply = exchange_reply(&w.app, &code, &client_id).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{}", reply.body);
    assert!(reply.body.contains("invalid_grant"), "{}", reply.body);
    assert!(w.gate.admin().grants().is_empty());
}

#[tokio::test]
async fn overlong_login_ids_look_like_any_wrong_login() {
    let w = world();
    let mut b = Browser::default();
    let page = b.get(&w.app, "/login").await;
    let long = "k".repeat(33);
    let reply = b.post(&w.app, "/login", &form_of(&page.body, &[("id", &long), ("password", "wrong password!!")])).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(reply.body.contains("아이디나 비밀번호가 맞지 않습니다"), "{}", reply.body);
}
