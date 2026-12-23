//! 브라우저 쪽: 쿠키 세션, CSRF, 로그인·TOTP·계정·동의 페이지, 앱이 쓰는 [`Session`] 추출기.
//!
//! 페이지는 스크립트 없는 HTML 이고 화면에 넣는 값은 모두 [`escape`] 를 거친다. 모든 페이지
//! 응답에 CSP 와 보안 헤더를 붙인다. 세션 쿠키 값은 SHA-256 해시로만 메모리에 둔다.
//!
//! 로그인 폼을 보는 방문자에게는 서버 상태가 없다. 로그인 폼의 CSRF 토큰은 로그인 쿠키에서
//! HMAC 으로 만들고(`session` 모듈), 세션은 비밀번호를 맞힌 뒤에 새 값으로 처음 생긴다.
//!
//! 로그인 절차는 비밀번호 → TOTP 코드(등록된 계정) → 비밀번호 변경·TOTP 등록(남은 계정)이다.
//! 절차를 마치기 전의 세션은 `/login/totp`, `/account`, `/logout` 에만 쓰이고 [`Session`] 이
//! 되지 않는다. 단계가 바뀔 때마다 쿠키 값을 새로 만든다.
//!
//! 인가 요청은 서버에 두지 않는다. 로그인 전에는 `next` 쿼리로, 동의 화면에서는 숨은 칸으로
//! 들고 다니고 받을 때마다 [`crate::oauth::OAuth::check`] 로 다시 확인한다. 그래서 서버가 다시
//! 시작해도 로그인만 다시 하면 이어진다.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::to_bytes;
use axum::extract::{FromRef, FromRequestParts, OriginalUri, Request, State};
use axum::http::header::{self, HeaderValue};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;

use crate::accounts::{AccountView, ChangeError, HashSlot, LoginError, TotpSetup, MIN_PASSWORD_CHARS};
use crate::http::{blocking, Gate};
use crate::oauth::{AuthRequest, Checked, OAuth};
use crate::secret::{random_token, same};
use crate::texts::{fill, fill_html, Texts};
use crate::session::{
    current, established, load_account, login_cookie, usable, with_cookie, with_login_cookie,
    Entry, Established, Stage,
};

/// 모든 페이지 응답의 Content-Security-Policy.
const CSP: &str = "default-src 'none'; style-src 'self'; form-action 'self'; \
                   frame-ancestors 'none'; base-uri 'none'";
/// 다른 출처에는 Referer 를 보내지 않는다. `no-referrer` 로 두면 브라우저가 같은 출처의 폼 POST 에도
/// `Origin: null` 을 붙여, 공개 주소와 같은 `Origin` 만 받는 검사에 모든 폼이 막힌다.
pub(crate) const REFERRER_POLICY: &str = "same-origin";
/// 페이지 폼 본문의 최대 크기(바이트).
const FORM_LIMIT: usize = 64 * 1024;
/// 인가 요청의 매개변수. 동의 화면의 숨은 칸으로 다시 받는다.
const AUTH_PARAMS: [&str; 8] = [
    "response_type",
    "client_id",
    "redirect_uri",
    "code_challenge",
    "code_challenge_method",
    "scope",
    "state",
    "resource",
];

const DEFAULT_CSS: &str = r#"body{margin:0;font-family:system-ui,-apple-system,"Segoe UI","Malgun Gothic",sans-serif;background:#f5f5f4;color:#1c1917;line-height:1.5}
main{max-width:30rem;margin:3rem auto;padding:2rem;background:#fff;border:1px solid #e7e5e4;border-radius:.5rem}
.app{margin:0;color:#78716c;font-size:.875rem}
h1{margin:.25rem 0 1.5rem;font-size:1.5rem}
h2{margin:1.5rem 0 .5rem;font-size:1.125rem}
form{margin:0 0 1rem}
label{display:block;margin:0 0 1rem;font-weight:600}
input{display:block;box-sizing:border-box;width:100%;margin-top:.25rem;padding:.5rem;font:inherit;border:1px solid #a8a29e;border-radius:.375rem}
button{padding:.5rem 1rem;font:inherit;border:0;border-radius:.375rem;background:#1d4ed8;color:#fff;cursor:pointer}
button.secondary{background:#e7e5e4;color:#1c1917}
code{word-break:break-all;background:#f5f5f4;padding:.125rem .25rem;border-radius:.25rem}
pre{max-width:100%;box-sizing:border-box;overflow-x:auto;white-space:pre-wrap;overflow-wrap:anywhere;background:#f5f5f4;padding:.5rem;border-radius:.375rem}
.error{padding:.75rem;background:#fef2f2;color:#991b1b;border-radius:.375rem}
.unverified{color:#b45309;font-size:.875rem}
dl{display:grid;grid-template-columns:auto 1fr;gap:.25rem 1rem}
dt{color:#78716c}
dd{margin:0}
"#;

/// 로그인을 마친 브라우저 세션. 앱의 페이지 핸들러가 추출기로 받는다.
///
/// 세션이 없거나 로그인 절차가 남았거나 계정이 비활성이면, `/login?next=<지금 경로와 쿼리>`
/// 로 보내는 303 이 거절값이다. bearer 토큰으로는 만들어지지 않는다. 상태를 바꾸는 폼에는
/// `csrf` 를 `name="csrf"` 인 숨은 칸으로 넣고, 받을 때 [`Session::check_csrf`] 로 확인한다.
#[derive(Clone)]
pub struct Session {
    pub account: AccountView,
    pub csrf: String,
    /// 요청에 `Origin` 이 없었거나 공개 주소와 같았다.
    origin_ok: bool,
}

impl Session {
    /// 폼의 `csrf` 값이 이 세션의 것이고, 요청의 `Origin`(있으면)이 공개 주소와 같은가.
    pub fn check_csrf(&self, submitted: &str) -> bool {
        self.origin_ok && same(&self.csrf, submitted)
    }
}

impl<S> FromRequestParts<S> for Session
where
    Gate: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let gate = Gate::from_ref(state);
        let uri = parts.extensions.get::<OriginalUri>().map_or(&parts.uri, |o| &o.0);
        let here = uri.path_and_query().map_or("/", |p| p.as_str()).to_string();
        match established(&gate, &parts.headers).await {
            Some(found) => Ok(Session {
                account: found.account,
                csrf: found.entry.csrf,
                origin_ok: origin_ok(&gate, &parts.headers),
            }),
            None => Err(to_login(&here)),
        }
    }
}

/// HTML 에 넣을 글자를 이스케이프한다(`&`, `<`, `>`, `"`, `'`).
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

impl Gate {
    /// 공통 틀에 넣은 페이지. `title` 은 이스케이프하고 `body_html` 은 그대로 넣는다(넣는 값은
    /// 부르는 쪽이 [`escape`] 한다). CSP, `X-Content-Type-Options: nosniff`,
    /// `Referrer-Policy: same-origin`, `Cache-Control: no-store` 를 붙인다.
    pub fn page(&self, title: &str, body_html: &str) -> Response {
        self.shell(title, "", body_html)
    }

    fn shell(&self, title: &str, head_html: &str, body_html: &str) -> Response {
        let app = escape(&self.config().app_name);
        let title = escape(title);
        let lang = escape(&self.config().texts.lang);
        let html = format!(
            r#"<!DOCTYPE html>
<html lang="{lang}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
{head_html}<title>{title} · {app}</title>
<link rel="stylesheet" href="/authgate.css">
</head>
<body>
<main>
<p class="app">{app}</p>
<h1>{title}</h1>
{body_html}
</main>
</body>
</html>
"#
        );
        secure(([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response())
    }
}

/// [`Gate::router`] 에 페이지 경로를 더한다.
pub(crate) fn routes(router: Router<Gate>) -> Router<Gate> {
    router
        .route("/login", get(login_get).post(login_post))
        .route("/login/totp", get(totp_get).post(totp_post))
        .route("/account", get(account_get).post(account_post))
        .route("/logout", post(logout))
        .route("/oauth/authorize", get(authorize_get).post(authorize_post))
        .route("/authgate.css", get(stylesheet))
}

// ---------------------------------------------------------------- 요청과 응답

/// 페이지 응답의 보안 헤더.
fn secure(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static(REFERRER_POLICY));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn with_status(mut response: Response, status: StatusCode) -> Response {
    *response.status_mut() = status;
    response
}

/// 이 서버 안으로 보내는 303. `location` 은 [`safe_next`] 를 거쳤거나 이 파일이 만든 경로다.
fn see_other(location: &str) -> Response {
    let location =
        HeaderValue::from_str(location).unwrap_or_else(|_| HeaderValue::from_static("/account"));
    secure((StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response())
}

fn to_login(next: &str) -> Response {
    see_other(&format!("/login?{}", query(&[("next", next)])))
}

/// `next` 를 붙인 경로.
fn with_next(path: &str, next: &str) -> String {
    format!("{path}?{}", query(&[("next", next)]))
}

/// `application/x-www-form-urlencoded` 쿼리.
fn query(pairs: &[(&str, &str)]) -> String {
    serde_urlencoded::to_string(pairs).unwrap_or_default()
}

/// 로그인 뒤 돌아갈 곳. 이 서버 안의 경로만 받는다: `/` 하나로 시작하고(`//`, `/\` 가 아니고)
/// 공백·제어 문자·ASCII 밖의 글자가 없는 것. 아니면 `/account`.
fn safe_next(next: Option<&str>) -> String {
    match next {
        Some(n)
            if n.starts_with('/')
                && !n.starts_with("//")
                && !n.starts_with("/\\")
                && n.bytes().all(|b| (0x21..=0x7e).contains(&b)) =>
        {
            n.to_string()
        }
        _ => "/account".to_string(),
    }
}

/// 쿼리나 폼의 매개변수. 깨졌거나 같은 이름이 두 번 오면 `None`.
fn unique(pairs: Option<Vec<(String, String)>>) -> Option<HashMap<String, String>> {
    let mut map = HashMap::new();
    for (name, value) in pairs? {
        if map.insert(name, value).is_some() {
            return None;
        }
    }
    Some(map)
}

fn query_params(uri: &Uri) -> Option<HashMap<String, String>> {
    unique(serde_urlencoded::from_str(uri.query().unwrap_or("")).ok())
}

fn next_of(uri: &Uri) -> String {
    let params = query_params(uri).unwrap_or_default();
    safe_next(params.get("next").map(String::as_str))
}

async fn read_form(request: Request) -> Option<HashMap<String, String>> {
    let is_form = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/x-www-form-urlencoded"));
    if !is_form {
        return None;
    }
    let bytes = to_bytes(request.into_body(), FORM_LIMIT).await.ok()?;
    unique(serde_urlencoded::from_bytes(&bytes).ok())
}

fn field<'a>(form: &'a HashMap<String, String>, name: &str) -> &'a str {
    form.get(name).map_or("", String::as_str)
}

/// `Origin` 이 없거나 공개 주소와 바이트 그대로 같다.
fn origin_ok(gate: &Gate, headers: &HeaderMap) -> bool {
    let public_url = gate.config().public_url.as_bytes();
    headers.get_all(header::ORIGIN).iter().all(|o| o.as_bytes() == public_url)
}

fn csrf_ok(entry: &Entry, form: &HashMap<String, String>) -> bool {
    form.get("csrf").is_some_and(|c| same(&entry.csrf, c))
}

fn message(gate: &Gate, status: StatusCode, title: &str, text: &str) -> Response {
    with_status(gate.page(title, &format!("<p>{}</p>", escape(text))), status)
}

fn forbidden(gate: &Gate) -> Response {
    let texts = &gate.config().texts;
    message(gate, StatusCode::FORBIDDEN, &texts.forbidden_title, &texts.forbidden_text)
}

fn bad_request(gate: &Gate) -> Response {
    let texts = &gate.config().texts;
    message(gate, StatusCode::BAD_REQUEST, &texts.bad_request_title, &texts.bad_request_text)
}

fn busy(gate: &Gate) -> Response {
    let texts = &gate.config().texts;
    message(gate, StatusCode::INTERNAL_SERVER_ERROR, &texts.error_title, &texts.error_text)
}

/// 비밀번호를 확인할 자리가 나지 않았다(동시에 확인하는 수의 한도). 기다리지 않고 503 으로 끝낸다.
fn hashing_busy(gate: &Gate) -> Response {
    let texts = &gate.config().texts;
    message(gate, StatusCode::SERVICE_UNAVAILABLE, &texts.wait_title, &texts.hashing_busy_text)
}

fn too_many(gate: &Gate) -> Response {
    let texts = &gate.config().texts;
    message(gate, StatusCode::TOO_MANY_REQUESTS, &texts.wait_title, &texts.too_many_text)
}

fn hidden(name: &str, value: &str) -> String {
    format!(r#"<input type="hidden" name="{}" value="{}">"#, escape(name), escape(value))
}

fn error_html(text: Option<&str>) -> String {
    text.map(|t| format!(r#"<p class="error">{}</p>"#, escape(t)) + "\n").unwrap_or_default()
}

fn logout_form(texts: &Texts, csrf: &str) -> String {
    format!(
        r#"<form method="post" action="/logout">{}<button type="submit" class="secondary">{}</button></form>"#,
        hidden("csrf", csrf),
        escape(&texts.logout)
    )
}

fn locked_message(texts: &Texts, until: u64, now: u64) -> String {
    let minutes = until.saturating_sub(now).div_ceil(60).max(1);
    let (hour, minute) = (until % 86_400 / 3600, until % 3600 / 60);
    fill(&texts.locked, &[("minutes", &minutes.to_string()), ("time", &format!("{hour:02}:{minute:02}"))])
}

/// 로그인 실패 글. 아이디가 있는지, 비활성인지는 드러내지 않는다.
fn login_failure(texts: &Texts, error: LoginError, now: u64) -> String {
    match error {
        LoginError::Locked { until, .. } => locked_message(texts, until, now),
        LoginError::Invalid | LoginError::Disabled => texts.login_invalid.clone(),
        LoginError::Busy => texts.hashing_busy_text.clone(),
    }
}

/// 로그인 확인이 실패한 것을 감사 기록에 남긴다. `detail` 은 정해진 짧은 이유(`password`, `totp`,
/// `disabled`, `unknown_account`)뿐이고, 받은 비밀번호·코드는 넣지 않는다. 없는 아이디면 받은 글을
/// 계정 id 로 적지 않는다(아이디 칸에 비밀번호를 적는 사람이 있다). 잠긴 동안의 거절은 적지 않고,
/// 이 시도로 잠금이 시작됐으면 `login_locked` 를 한 번 더 적는다.
fn audit_failure(oauth: &OAuth, error: LoginError, account_id: Option<&str>, check: &str, addr: &str) {
    let reason = match (account_id, error) {
        (None, _) => "unknown_account",
        (Some(_), LoginError::Disabled) => "disabled",
        (Some(_), _) => check,
    };
    if matches!(error, LoginError::Locked { started: false, .. } | LoginError::Busy) {
        return;
    }
    oauth.audit("login_failed", account_id, None, Some(addr), Some(reason));
    if matches!(error, LoginError::Locked { started: true, .. }) {
        oauth.audit("login_locked", account_id, None, Some(addr), Some(reason));
    }
}

/// 로그인 절차를 모두 마쳐 세션이 로그인한 상태가 된 것을 감사 기록에 남긴다.
async fn audit_signed_in(gate: &Gate, account_id: &str, addr: &str) {
    let oauth: Arc<OAuth> = gate.oauth().clone();
    let (id, addr) = (account_id.to_string(), addr.to_string());
    blocking(move || oauth.audit("login_succeeded", Some(&id), None, Some(&addr), None)).await;
}

// ---------------------------------------------------------------- 로그인

fn login_form(gate: &Gate, csrf: &str, next: &str, id: &str, error: Option<&str>) -> Response {
    let texts = &gate.config().texts;
    let body = format!(
        r#"{error}<form method="post" action="/login">
{csrf}{next}
<label>{label_id}<input name="id" value="{id}" autocomplete="username" required autofocus></label>
<label>{label_password}<input type="password" name="password" autocomplete="current-password" required></label>
<button type="submit">{submit}</button>
</form>"#,
        error = error_html(error),
        csrf = hidden("csrf", csrf),
        next = hidden("next", next),
        id = escape(id),
        label_id = escape(&texts.label_id),
        label_password = escape(&texts.label_password),
        submit = escape(&texts.next),
    );
    gate.page(&texts.login_title, &body)
}

/// 새 로그인 쿠키를 심고 그 쿠키에 묶인 CSRF 토큰으로 그린 로그인 폼. 서버에는 아무것도 두지 않는다.
fn fresh_login_form(gate: &Gate, next: &str, error: Option<&str>) -> Response {
    let cookie = random_token();
    let page = login_form(gate, &gate.sessions().login_csrf(&cookie), next, "", error);
    with_login_cookie(page, gate, Some(&cookie))
}

async fn login_get(State(gate): State<Gate>, uri: Uri, headers: HeaderMap) -> Response {
    let next = next_of(&uri);
    if established(&gate, &headers).await.is_some() {
        return see_other(&next);
    }
    match login_cookie(&gate, &headers) {
        Some(cookie) => login_form(&gate, &gate.sessions().login_csrf(&cookie), &next, "", None),
        None => fresh_login_form(&gate, &next, None),
    }
}

async fn login_post(State(gate): State<Gate>, request: Request) -> Response {
    let headers = request.headers().clone();
    let addr = gate.addr_of(&headers, request.extensions());
    if !origin_ok(&gate, &headers) {
        return forbidden(&gate);
    }
    if !gate.allow_login_attempt(&addr) {
        return too_many(&gate);
    }
    let Some(form) = read_form(request).await else { return bad_request(&gate) };
    let next = safe_next(form.get("next").map(String::as_str));
    // 로그인 쿠키에 묶인 CSRF 토큰이 맞아야 비밀번호를 본다. 쿠키가 없거나 서버가 다시 시작해
    // 키가 바뀌었으면 새 쿠키로 폼을 다시 그린다(비밀번호 확인도, 실패 횟수도 없다).
    let csrf = login_cookie(&gate, &headers).map(|c| gate.sessions().login_csrf(&c));
    let Some(csrf) = csrf.filter(|c| same(c, field(&form, "csrf"))) else {
        return fresh_login_form(&gate, &next, Some(&gate.config().texts.login_stale));
    };
    let id = field(&form, "id").trim().to_string();
    let password = field(&form, "password").to_string();
    // argon2 를 돌릴 자리를 블로킹 스레드 밖에서 기다린다. 오래 나지 않으면 기다리지 않고 503 이다.
    let Some(slot) = HashSlot::acquire().await else { return hashing_busy(&gate) };
    let accounts = gate.accounts().clone();
    let oauth = gate.oauth().clone();
    let (who, from) = (id.clone(), addr.clone());
    // 세션은 여기서 처음 생긴다. 값은 로그인 쿠키와 상관없는 새 난수이고, 로그인 쿠키는 지운다.
    let old = current(&gate, &headers).map(|(value, _)| value);
    let held = gate.clone();
    let Some(result) = blocking(move || {
        let result = accounts.verify_login(&slot, &who, &password);
        drop(slot);
        // 계정이 있는지는 기록에만 쓴다. 맞든 틀리든, 있든 없든 같은 일(조회 한 번, 기록 한 줄)을 해
        // 응답과 응답 시간으로는 드러나지 않게 한다.
        let known = accounts.exists(&who);
        let verified = match result {
            Ok(verified) => verified,
            Err(error) => {
                audit_failure(&oauth, error, known.then_some(who.as_str()), "password", &from);
                return Err(error);
            }
        };
        // 비밀번호를 확인한 뒤 관리자가 재설정하거나 멈췄으면 세션을 만들지 않는다. 계정 잠금 안에서 계정이
        // 그대로인지 보고, 단계도 그때의 계정으로 정한 뒤 세션을 만든다(관리자는 같은 잠금 안에서 세션을 지운다).
        // 비밀번호 변경이 남았어도 TOTP 가 있으면 코드부터 받는다(관리자가 비밀번호만 재설정한 계정).
        accounts.while_unchanged(&verified, |account| {
            let stage = match (account.totp_secret.is_some(), account.must_change_password) {
                (true, false) => Stage::Totp { then_setup: false },
                (true, true) => Stage::Totp { then_setup: true },
                (false, _) => Stage::Setup,
            };
            let entry = Entry::new(&held, &who, stage);
            (stage, held.sessions().start(old.as_deref(), entry, held.clock().now()))
        })
    })
    .await
    else {
        return busy(&gate);
    };
    let (stage, fresh) = match result {
        Ok(started) => started,
        Err(error) => {
            let text = login_failure(&gate.config().texts, error, gate.clock().now());
            return login_form(&gate, &csrf, &next, &id, Some(&text));
        }
    };
    let path = if stage == Stage::Setup { "/account" } else { "/login/totp" };
    let response = with_cookie(see_other(&with_next(path, &next)), &gate, Some(&fresh));
    with_login_cookie(response, &gate, None)
}

fn totp_form(gate: &Gate, csrf: &str, next: &str, error: Option<&str>) -> Response {
    let texts = &gate.config().texts;
    let body = format!(
        r#"{error}<p>{prompt}</p>
<form method="post" action="/login/totp">
{csrf}{next}
<label>{label_code}<input name="code" inputmode="numeric" autocomplete="one-time-code" required autofocus></label>
<button type="submit">{submit}</button>
</form>
{logout}"#,
        error = error_html(error),
        csrf = hidden("csrf", csrf),
        next = hidden("next", next),
        logout = logout_form(texts, csrf),
        prompt = escape(&texts.totp_prompt),
        label_code = escape(&texts.label_code),
        submit = escape(&texts.sign_in),
    );
    gate.page(&texts.totp_title, &body)
}

async fn totp_get(State(gate): State<Gate>, uri: Uri, headers: HeaderMap) -> Response {
    let next = next_of(&uri);
    match current(&gate, &headers) {
        Some((_, entry)) if matches!(entry.stage, Stage::Totp { .. }) => {
            totp_form(&gate, &entry.csrf, &next, None)
        }
        _ => to_login(&next),
    }
}

async fn totp_post(State(gate): State<Gate>, request: Request) -> Response {
    let headers = request.headers().clone();
    let addr = gate.addr_of(&headers, request.extensions());
    if !origin_ok(&gate, &headers) {
        return forbidden(&gate);
    }
    if !gate.allow_login_attempt(&addr) {
        return too_many(&gate);
    }
    let Some(form) = read_form(request).await else { return bad_request(&gate) };
    let next = safe_next(form.get("next").map(String::as_str));
    let Some((value, entry)) = current(&gate, &headers) else { return to_login(&next) };
    let Stage::Totp { then_setup } = entry.stage else { return to_login(&next) };
    if !csrf_ok(&entry, &form) {
        return forbidden(&gate);
    }
    let accounts = gate.accounts().clone();
    let oauth = gate.oauth().clone();
    let (id, from) = (entry.account_id.clone(), addr.clone());
    let code = field(&form, "code").to_string();
    let Some(result) = blocking(move || {
        let result = accounts.check_totp(&id, &code);
        if let Err(error) = result {
            audit_failure(&oauth, error, Some(&id), "totp", &from);
        }
        result
    })
    .await
    else {
        return busy(&gate);
    };
    if let Err(error) = result {
        let text = match error {
            LoginError::Locked { until, .. } => locked_message(&gate.config().texts, until, gate.clock().now()),
            LoginError::Invalid | LoginError::Disabled => gate.config().texts.totp_invalid.clone(),
            LoginError::Busy => gate.config().texts.try_later.clone(),
        };
        return totp_form(&gate, &entry.csrf, &next, Some(&text));
    }
    let stage = if then_setup { Stage::Setup } else { Stage::Done };
    let now = gate.clock().now();
    // 코드를 확인한 뒤 관리자가 계정을 멈추거나 재설정해 이 세션을 지웠으면 새 세션을 만들지 않는다.
    let Some(fresh) = gate.sessions().replace(&value, Entry::new(&gate, &entry.account_id, stage), now) else {
        return with_cookie(to_login(&next), &gate, None);
    };
    if !then_setup {
        audit_signed_in(&gate, &entry.account_id, &addr).await;
    }
    let target = if then_setup { with_next("/account", &next) } else { next };
    with_cookie(see_other(&target), &gate, Some(&fresh))
}

// ---------------------------------------------------------------- 계정

fn password_form(texts: &Texts, csrf: &str, next: &str, with_current: bool) -> String {
    let current = if with_current {
        format!(
            "<label>{}<input type=\"password\" name=\"current_password\" autocomplete=\"current-password\" required></label>\n",
            escape(&texts.label_current_password)
        )
    } else {
        String::new()
    };
    format!(
        r#"<h2>{heading}</h2>
<form method="post" action="/account">
{csrf}{next}
{current}<label>{label_new}<input type="password" name="new_password" autocomplete="new-password" minlength="{MIN_PASSWORD_CHARS}" required></label>
<label>{label_confirm}<input type="password" name="confirm_password" autocomplete="new-password" minlength="{MIN_PASSWORD_CHARS}" required></label>
<button type="submit">{submit}</button>
</form>
"#,
        csrf = hidden("csrf", csrf),
        next = hidden("next", next),
        heading = escape(&texts.password_heading),
        label_new = escape(&fill(&texts.label_new_password, &[("min", &MIN_PASSWORD_CHARS.to_string())])),
        label_confirm = escape(&texts.label_confirm_password),
        submit = escape(&texts.change_password),
    )
}

fn enroll_form(texts: &Texts, csrf: &str, next: &str, totp: &TotpSetup) -> String {
    format!(
        r#"<h2>{heading}</h2>
<p>{prompt}</p>
<p>{label_secret}: <code>{secret}</code></p>
<p>{label_uri}: <code>{uri}</code></p>
<form method="post" action="/account">
{csrf}{next}
<label>{label_code}<input name="code" inputmode="numeric" autocomplete="one-time-code" required></label>
<button type="submit">{submit}</button>
</form>
"#,
        secret = escape(&totp.secret),
        uri = escape(&totp.uri),
        csrf = hidden("csrf", csrf),
        next = hidden("next", next),
        heading = escape(&texts.enroll_heading),
        prompt = escape(&texts.enroll_prompt),
        label_secret = escape(&texts.label_secret),
        label_uri = escape(&texts.label_uri),
        label_code = escape(&texts.label_code),
        submit = escape(&texts.enroll),
    )
}

/// 계정 화면. 처음 설정이면 남은 일(비밀번호 변경, 그다음 TOTP 등록)만 보인다.
async fn account_page(
    gate: &Gate,
    value: &str,
    entry: &Entry,
    account: &AccountView,
    next: &str,
    error: Option<&str>,
) -> Response {
    let csrf = &entry.csrf;
    let texts = &gate.config().texts;
    let setup = entry.stage == Stage::Setup;
    let mut body = error_html(error);
    if setup {
        let greeting = fill(&texts.setup_greeting, &[("name", &account.name), ("id", &account.id)]);
        body.push_str(&format!("<p>{}</p>\n", escape(&greeting)));
    } else {
        body.push_str(&format!(
            "<dl><dt>{}</dt><dd>{}</dd><dt>{}</dt><dd>{}</dd><dt>{}</dt><dd>{}</dd><dt>{}</dt><dd>{}</dd></dl>\n",
            escape(&texts.label_name),
            escape(&account.name),
            escape(&texts.label_id),
            escape(&account.id),
            escape(&texts.label_email),
            escape(&account.email),
            escape(&texts.label_role),
            escape(&account.role)
        ));
    }
    if setup && account.must_change_password {
        body.push_str(&password_form(texts, csrf, next, false));
    } else if !account.has_totp {
        let totp = match &entry.totp {
            Some(totp) => totp.clone(),
            None => {
                let accounts = gate.accounts().clone();
                let id = account.id.clone();
                let Some(Ok(totp)) = blocking(move || accounts.begin_totp(&id)).await else {
                    return busy(gate);
                };
                gate.sessions().set_totp(value, Some(totp.clone()));
                totp
            }
        };
        body.push_str(&enroll_form(texts, csrf, next, &totp));
    } else {
        body.push_str(&password_form(texts, csrf, next, true));
        body.push_str(&format!("<h2>{}</h2>\n<p>{}</p>\n", escape(&texts.totp_heading), escape(&texts.totp_enrolled)));
    }
    body.push_str(&logout_form(texts, csrf));
    gate.page(if setup { &texts.setup_title } else { &texts.account_title }, &body)
}

async fn account_get(State(gate): State<Gate>, uri: Uri, headers: HeaderMap) -> Response {
    let next = next_of(&uri);
    let Some((value, entry)) = current(&gate, &headers) else { return to_login(&next) };
    match entry.stage {
        Stage::Totp { .. } => see_other(&with_next("/login/totp", &next)),
        Stage::Setup | Stage::Done => match usable(&gate, &value, &entry).await {
            Some(account) => account_page(&gate, &value, &entry, &account, &next, None).await,
            None => to_login(&next),
        },
    }
}

async fn account_post(State(gate): State<Gate>, request: Request) -> Response {
    let headers = request.headers().clone();
    let addr = gate.addr_of(&headers, request.extensions());
    if !origin_ok(&gate, &headers) {
        return forbidden(&gate);
    }
    let Some(form) = read_form(request).await else { return bad_request(&gate) };
    let next = safe_next(form.get("next").map(String::as_str));
    let Some((value, entry)) = current(&gate, &headers) else { return to_login(&next) };
    match entry.stage {
        Stage::Totp { .. } => return see_other(&with_next("/login/totp", &next)),
        Stage::Setup | Stage::Done => {}
    }
    if !csrf_ok(&entry, &form) {
        return forbidden(&gate);
    }
    let Some(account) = usable(&gate, &value, &entry).await else { return to_login(&next) };
    let result = if form.contains_key("code") {
        enroll(&gate, &value, &entry, &account, field(&form, "code")).await
    } else if form.contains_key("new_password") {
        change_password(&gate, &value, &entry, &account, &form, &addr).await
    } else {
        return bad_request(&gate);
    };
    match result {
        Ok(()) => finish(&gate, &value, &entry, &next, &addr).await,
        Err(Refused::Retry(text)) => account_page(&gate, &value, &entry, &account, &next, Some(&text)).await,
        Err(Refused::Relogin) => {
            gate.sessions().remove(&value);
            with_cookie(to_login(&next), &gate, None)
        }
    }
}

/// 계정 화면의 요청을 받지 않은 이유.
enum Refused {
    /// 글을 보여 주고 다시 받는다.
    Retry(String),
    /// 요청을 확인하는 사이 관리자가 계정을 멈추거나 재설정해 이 세션이 끝났다. 아무것도 바꾸지 않았다.
    Relogin,
}

/// 비밀번호를 바꾼다. 처음 설정의 변경이 아니면 지금 비밀번호를 확인한다. 바꾸면 이 계정의
/// 다른 세션을 지운다. 확인·해시 뒤, 저장은 계정 잠금 안에서 비밀번호 해시가 확인한 그대로이고 이 세션이 남았을
/// 때만 한다(그 사이 관리자의 재설정·비활성이 있었으면 덮어쓰지 않는다).
async fn change_password(
    gate: &Gate,
    value: &str,
    entry: &Entry,
    account: &AccountView,
    form: &HashMap<String, String>,
    addr: &str,
) -> Result<(), Refused> {
    let new = field(form, "new_password").to_string();
    if new != field(form, "confirm_password") {
        return Err(Refused::Retry(gate.config().texts.password_mismatch.clone()));
    }
    let need_current = !(entry.stage == Stage::Setup && account.must_change_password);
    let current = need_current.then(|| field(form, "current_password").to_string());
    // 지금 비밀번호 확인과 새 비밀번호 해시를 한 자리에서 차례로 한다.
    let Some(slot) = HashSlot::acquire().await else {
        return Err(Refused::Retry(gate.config().texts.request_busy.clone()));
    };
    let accounts = gate.accounts().clone();
    let id = account.id.clone();
    let now = gate.clock().now();
    let oauth = gate.oauth().clone();
    let from = addr.to_string();
    let held = gate.clone();
    // 글은 블로킹 스레드로 넘길 수 있게 복사해 둔다.
    let texts = gate.config().texts.clone();
    let session = value.to_string();
    let result = blocking(move || {
        let change = accounts.prepare_password_change(&slot, &id, current.as_deref(), &new);
        drop(slot);
        let change = match change {
            Ok(change) => change,
            Err(ChangeError::Current(error)) => {
                // 로그인이 아니므로 실패는 적지 않지만, 이 실패로 계정이 잠겼으면 잠금은 적는다.
                if matches!(error, LoginError::Locked { started: true, .. }) {
                    oauth.audit("login_locked", Some(&id), None, Some(&from), Some("password"));
                }
                return Err(Refused::Retry(match error {
                    LoginError::Locked { until, .. } => locked_message(&texts, until, now),
                    _ => texts.current_password_wrong.clone(),
                }));
            }
            Err(ChangeError::Stale) => return Err(Refused::Relogin),
            Err(ChangeError::TooShort | ChangeError::Failed) => {
                return Err(Refused::Retry(fill(&texts.password_too_short, &[("min", &MIN_PASSWORD_CHARS.to_string())])))
            }
        };
        // 이 세션이 남았으면 같은 계정 잠금 안에서 다른 세션을 지우고 저장한다(옛 비밀번호로 들어온 세션이 뒤이어 덮어쓰지 못한다).
        accounts.commit_password_change(change, || claim_session(&held, &session, &id)).map_err(|error| match error {
            ChangeError::Stale => Refused::Relogin,
            _ => Refused::Retry(texts.password_failed.clone()),
        })
    })
    .await;
    result.unwrap_or_else(|| Err(Refused::Retry(gate.config().texts.try_later.clone())))?;
    Ok(())
}

/// 계정 잠금 안에서 저장 직전에 부른다: 세션 `session` 이 남았으면 그 계정의 다른 세션을 지우고 참.
/// 지우기를 저장과 같은 잠금 안에서 해야, 옛 비밀번호로 들어온 다른 세션이 그 사이에 변경을 저장하지 못한다.
fn claim_session(gate: &Gate, session: &str, account_id: &str) -> bool {
    gate.sessions().keep_only(session, account_id, gate.clock().now())
}

/// 세션에 둔 비밀키로 TOTP 를 등록한다. 저장은 계정 잠금 안에서 이 세션이 남았을 때만 한다.
async fn enroll(
    gate: &Gate,
    value: &str,
    entry: &Entry,
    account: &AccountView,
    code: &str,
) -> Result<(), Refused> {
    let Some(totp) = entry.totp.clone() else {
        return Err(Refused::Retry(gate.config().texts.enroll_no_secret.clone()));
    };
    let accounts = gate.accounts().clone();
    let id = account.id.clone();
    let code = code.to_string();
    let held = gate.clone();
    let session = value.to_string();
    let confirmed = blocking(move || {
        // 새 OTP 로 등록을 마친 세션 말고, 이 계정의 다른 세션(관리자가 OTP 를 초기화하기 전의 것)은 같은 잠금 안에서 지운다.
        accounts.confirm_totp_while(&id, &totp.secret, &code, || claim_session(&held, &session, &id)).is_ok()
    })
    .await;
    if confirmed != Some(true) {
        if !gate.sessions().holds(value, &account.id, gate.clock().now()) {
            return Err(Refused::Relogin);
        }
        return Err(Refused::Retry(gate.config().texts.enroll_code_wrong.clone()));
    }
    gate.sessions().set_totp(value, None);
    Ok(())
}

/// 설정을 하나 마친 뒤. 처음 설정이 모두 끝났으면 로그인을 마친 세션으로 바꾸고 `next` 로 간다.
/// 그 사이 관리자가 이 세션을 지웠으면 로그인을 마친 세션을 만들지 않고 로그인으로 보낸다.
async fn finish(gate: &Gate, value: &str, entry: &Entry, next: &str, addr: &str) -> Response {
    if entry.stage != Stage::Setup {
        return see_other("/account");
    }
    let account = load_account(gate, &entry.account_id).await;
    if !account.is_some_and(|a| !a.must_change_password && a.has_totp) {
        return see_other(&with_next("/account", next));
    }
    let done = Entry::new(gate, &entry.account_id, Stage::Done);
    let Some(fresh) = gate.sessions().replace(value, done, gate.clock().now()) else {
        return with_cookie(to_login(next), gate, None);
    };
    audit_signed_in(gate, &entry.account_id, addr).await;
    with_cookie(see_other(next), gate, Some(&fresh))
}

async fn logout(State(gate): State<Gate>, request: Request) -> Response {
    let headers = request.headers().clone();
    if !origin_ok(&gate, &headers) {
        return forbidden(&gate);
    }
    let Some(form) = read_form(request).await else { return bad_request(&gate) };
    let Some((value, entry)) = current(&gate, &headers) else {
        return with_cookie(see_other("/login"), &gate, None);
    };
    if !csrf_ok(&entry, &form) {
        return forbidden(&gate);
    }
    gate.sessions().remove(&value);
    with_cookie(see_other("/login"), &gate, None)
}

// ---------------------------------------------------------------- 동의

/// 인가 요청을 확인한다. client_id 와 redirect_uri 가 등록된 짝이 아니면 오류 페이지를, 그
/// 밖의 오류면 클라이언트에 돌려보내는 응답을 `Err` 로 준다.
async fn examine(
    gate: &Gate,
    params: &HashMap<String, String>,
    account: &AccountView,
    via_form: bool,
) -> Result<(AuthRequest, Checked), Response> {
    let value = |name: &str| params.get(name).filter(|v| !v.is_empty()).cloned();
    let (Some(client_id), Some(redirect_uri)) = (value("client_id"), value("redirect_uri")) else {
        return Err(refuse(gate, &gate.config().texts.authorize_missing));
    };
    let ledger = gate.accounts().ledger();
    let (id, uri) = (client_id.clone(), redirect_uri.clone());
    let known = blocking(move || {
        let clients = ledger.store.clients().ok()?;
        Some(clients.iter().any(|c| c.client_id == id && c.redirect_uris.contains(&uri)))
    })
    .await
    .flatten();
    match known {
        Some(true) => {}
        Some(false) => {
            return Err(refuse(gate, &gate.config().texts.authorize_unknown_client))
        }
        None => return Err(busy(gate)),
    }
    let req = AuthRequest {
        client_id,
        redirect_uri,
        code_challenge: value("code_challenge").unwrap_or_default(),
        code_challenge_method: value("code_challenge_method").unwrap_or_default(),
        scope: value("scope"),
        state: params.get("state").cloned(),
        resource: value("resource"),
    };
    if params.get("response_type").map(String::as_str) != Some("code") {
        let error = [("error", "unsupported_response_type"), ("error_description", "response_type must be code")];
        return Err(back(gate, &req, &error, via_form));
    }
    let oauth = gate.oauth().clone();
    let role = account.role.clone();
    let Some((req, result)) = blocking(move || {
        let result = oauth.check(&req, &role);
        (req, result)
    })
    .await
    else {
        return Err(busy(gate));
    };
    match result {
        Ok(checked) => Ok((req, checked)),
        Err(e) if e.code == "server_error" => Err(busy(gate)),
        Err(e) => {
            let error = [("error", e.code), ("error_description", e.description.as_str())];
            Err(back(gate, &req, &error, via_form))
        }
    }
}

/// 클라이언트에 돌려보낼 수 없는 인가 오류.
fn refuse(gate: &Gate, text: &str) -> Response {
    message(gate, StatusCode::BAD_REQUEST, &gate.config().texts.authorize_bad_title, text)
}

/// 클라이언트의 redirect 주소로 돌려보낸다. `state` 는 받은 그대로 붙인다.
///
/// 동의 폼의 답이면 303 대신 이동 페이지를 쓴다. CSP 의 `form-action 'self'` 는 폼 제출 뒤의
/// redirect 에도 걸리는 브라우저가 있어, 다른 출처로의 303 이 막힐 수 있다.
fn back(gate: &Gate, req: &AuthRequest, pairs: &[(&str, &str)], via_form: bool) -> Response {
    let mut all = pairs.to_vec();
    if let Some(state) = &req.state {
        all.push(("state", state));
    }
    let joiner = if req.redirect_uri.contains('?') { '&' } else { '?' };
    let url = format!("{}{joiner}{}", req.redirect_uri, query(&all));
    match HeaderValue::from_str(&url) {
        Ok(location) if !via_form => {
            secure((StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response())
        }
        _ => leave(gate, &url),
    }
}

/// 스크립트 없이 `<meta http-equiv="refresh">` 와 링크로 넘어가는 페이지.
fn leave(gate: &Gate, url: &str) -> Response {
    let texts = &gate.config().texts;
    let url = escape(url);
    let head = format!("<meta http-equiv=\"refresh\" content=\"0;url={url}\">\n");
    let link = format!("<a href=\"{url}\">{}</a>", escape(&texts.leave_link));
    let body = format!("<p>{}</p>", fill_html(&texts.leave_text, &[("link", &link)]));
    gate.shell(&texts.leave_title, &head, &body)
}

/// redirect 주소의 `스킴://호스트[:포트]`.
fn destination(uri: &str) -> &str {
    let Some((scheme, rest)) = uri.split_once("://") else { return uri };
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    &uri[..scheme.len() + 3 + authority.len()]
}

fn consent_page(gate: &Gate, found: &Established, req: &AuthRequest, checked: &Checked) -> Response {
    let config = gate.config();
    let texts = &config.texts;
    let name = checked.client.client_name.trim();
    let name = if name.is_empty() { texts.unnamed_client.as_str() } else { name };
    let scopes: String = checked
        .scopes
        .iter()
        .map(|scope| {
            let about = config.scopes.iter().find(|(s, _)| s == scope).map_or("", |(_, d)| d);
            format!("<li><code>{}</code> {}</li>\n", escape(scope), escape(about))
        })
        .collect();
    let mut fields = hidden("csrf", &found.entry.csrf);
    for (name, value) in [
        ("response_type", "code"),
        ("client_id", &req.client_id),
        ("redirect_uri", &req.redirect_uri),
        ("code_challenge", &req.code_challenge),
        ("code_challenge_method", &req.code_challenge_method),
    ] {
        fields.push_str(&hidden(name, value));
    }
    for (name, value) in [("scope", &req.scope), ("state", &req.state), ("resource", &req.resource)] {
        if let Some(value) = value {
            fields.push_str(&hidden(name, value));
        }
    }
    // 클라이언트 이름과 돌아갈 주소는 코드가 강조해 넣는다. 글(texts)에는 자리만 있다.
    let client = format!(r#"<strong>{}</strong> <span class="unverified">{}</span>"#, escape(name), escape(&texts.unverified));
    let request = fill_html(
        &texts.consent_request,
        &[
            ("client", &client),
            ("account", &escape(&found.account.name)),
            ("id", &escape(&found.account.id)),
            ("app", &escape(&config.app_name)),
        ],
    );
    let target = format!("<strong>{}</strong>", escape(destination(&req.redirect_uri)));
    let notice = fill_html(&texts.consent_notice, &[("destination", &target)]);
    let body = format!(
        r#"<p>{request}</p>
<p>{notice}</p>
<h2>{heading}</h2>
<ul>
{scopes}</ul>
<form method="post" action="/oauth/authorize">
{fields}
<button type="submit" name="decision" value="allow">{allow}</button>
<button type="submit" name="decision" value="deny" class="secondary">{deny}</button>
</form>"#,
        heading = escape(&texts.consent_heading),
        allow = escape(&texts.allow),
        deny = escape(&texts.deny),
    );
    gate.page(&texts.consent_title, &body)
}

async fn authorize_get(State(gate): State<Gate>, uri: Uri, headers: HeaderMap) -> Response {
    let here = uri.path_and_query().map_or("/", |p| p.as_str()).to_string();
    let Some(found) = established(&gate, &headers).await else { return to_login(&here) };
    let Some(params) = query_params(&uri) else {
        return refuse(&gate, &gate.config().texts.authorize_bad_params);
    };
    match examine(&gate, &params, &found.account, false).await {
        Ok((req, checked)) => consent_page(&gate, &found, &req, &checked),
        Err(response) => response,
    }
}

async fn authorize_post(State(gate): State<Gate>, request: Request) -> Response {
    let headers = request.headers().clone();
    let addr = gate.addr_of(&headers, request.extensions());
    if !origin_ok(&gate, &headers) {
        return forbidden(&gate);
    }
    let Some(form) = read_form(request).await else { return bad_request(&gate) };
    // 세션이 사라졌으면(서버 재시작, 관리자의 재설정 등) 같은 인가 요청으로 돌아오게 로그인으로 보낸다.
    let relogin = |form: &HashMap<String, String>| {
        let pairs: Vec<(&str, &str)> = AUTH_PARAMS
            .iter()
            .filter_map(|name| form.get(*name).map(|v| (*name, v.as_str())))
            .collect();
        to_login(&format!("/oauth/authorize?{}", query(&pairs)))
    };
    let Some(found) = established(&gate, &headers).await else { return relogin(&form) };
    if !csrf_ok(&found.entry, &form) {
        return forbidden(&gate);
    }
    let allow = match field(&form, "decision") {
        "allow" => true,
        "deny" => false,
        _ => return bad_request(&gate),
    };
    let (req, checked) = match examine(&gate, &form, &found.account, true).await {
        Ok(checked) => checked,
        Err(response) => return response,
    };
    let oauth = gate.oauth().clone();
    let account_id = found.account.id.clone();
    if !allow {
        let client_id = req.client_id.clone();
        let denied = blocking(move || {
            oauth.audit("consent_denied", Some(&account_id), Some(&client_id), Some(&addr), None)
        });
        denied.await;
        return back(&gate, &req, &[("error", "access_denied")], true);
    }
    // 코드는 인가 코드 잠금 안에서 이 세션이 남았을 때만 낸다. 동의를 확인하는 사이 관리자가 계정을 멈추거나
    // 재설정했으면 세션은 지워졌고, 코드도 내지 않는다(관리자는 같은 잠금 안에서 세션과 코드를 지운다).
    let held = gate.clone();
    let session = found.value.clone();
    let issued = blocking(move || {
        let still_signed_in = || held.sessions().holds(&session, &account_id, held.clock().now());
        let code = oauth.issue_code_while(&req, &account_id, &checked.scopes, still_signed_in);
        if code.is_some() {
            oauth.audit("consent_granted", Some(&account_id), Some(&req.client_id), Some(&addr), None);
        }
        (req, code)
    })
    .await;
    let Some((req, code)) = issued else { return busy(&gate) };
    let Some(code) = code else { return relogin(&form) };
    back(&gate, &req, &[("code", &code)], true)
}

async fn stylesheet(State(gate): State<Gate>) -> Response {
    let css = gate.config().stylesheet.clone().unwrap_or_else(|| DEFAULT_CSS.to_string());
    secure(([(header::CONTENT_TYPE, "text/css; charset=utf-8")], css).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::totp_code;
    use crate::secret::{Clock, TestClock};
    use crate::store::FileStore;
    use crate::Config;
    use axum::body::Body;
    use std::sync::Arc;
    use tower::ServiceExt;

    struct Reply {
        status: StatusCode,
        headers: HeaderMap,
        body: String,
    }

    impl Reply {
        fn cookie(&self, name: &str) -> String {
            let prefix = format!("{name}=");
            self.headers
                .get_all(header::SET_COOKIE)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .find_map(|v| v.strip_prefix(&prefix)?.split(';').next().map(str::to_string))
                .unwrap_or_else(|| panic!("{name} 쿠키가 없다"))
        }

        fn csrf(&self) -> String {
            let after = self.body.split_once(r#"name="csrf" value=""#).unwrap().1;
            after.split_once('"').unwrap().0.to_string()
        }
    }

    async fn send(router: &Router, request: axum::http::Request<Body>) -> Reply {
        let response = router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        Reply { status, headers, body: String::from_utf8(bytes.to_vec()).unwrap() }
    }

    fn post(uri: &str, cookie: &str, form: &[(&str, &str)]) -> axum::http::Request<Body> {
        axum::http::Request::post(uri)
            .header(header::COOKIE, cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(query(form)))
            .unwrap()
    }

    fn get_req(uri: &str, cookie: Option<&str>) -> axum::http::Request<Body> {
        let mut builder = axum::http::Request::get(uri);
        if let Some(cookie) = cookie {
            builder = builder.header(header::COOKIE, cookie);
        }
        builder.body(Body::empty()).unwrap()
    }

    /// 앱이 `Config::texts` 에서 바꾼 글이 페이지에 나오고, 바꾸지 않은 글은 기본 그대로다. 글에 마크업을 적어도
    /// 글로만 보인다(설정으로 페이지에 HTML 을 끼워 넣을 수 없다). 값이 들어갈 자리는 채워진다.
    #[tokio::test]
    async fn an_app_can_change_the_page_texts_but_not_inject_markup() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(FileStore::new(dir.path()).unwrap());
        let clock = Arc::new(TestClock::new(1_000_000_020));
        let config = Config {
            app_name: "Demo".into(),
            public_url: "https://h.example".into(),
            resource_path: "/mcp".into(),
            roles: vec![("member".into(), Vec::new())],
            texts: Texts {
                lang: "en".into(),
                login_title: "Sign in".into(),
                label_id: "User <b>ID</b>".into(),
                next: "Continue".into(),
                login_invalid: "Wrong <i>credentials</i>.".into(),
                setup_greeting: "Welcome {name} ({id}), finish <setup> first.".into(),
                label_new_password: "New password (at least {min} characters)".into(),
                ..Texts::default()
            },
            ..Default::default()
        };
        let gate = Gate::open_with(config, store, clock.clone()).unwrap();
        let password = gate.admin().add_account("kim", "Kim <K>", "kim@h.example", "member").unwrap();
        let router = gate.router();

        let page = send(&router, get_req("/login", None)).await;
        assert!(page.body.contains(r#"<html lang="en">"#), "{}", page.body);
        assert!(page.body.contains("<h1>Sign in</h1>") && page.body.contains("<title>Sign in · Demo</title>"), "{}", page.body);
        assert!(page.body.contains("<label>User &lt;b&gt;ID&lt;/b&gt;<input"), "{}", page.body);
        assert!(page.body.contains(r#"<button type="submit">Continue</button>"#), "{}", page.body);
        // 바꾸지 않은 글은 기본 그대로다.
        assert!(page.body.contains("<label>비밀번호<input"), "{}", page.body);

        let login = format!("__Host-authgate_login={}", page.cookie("__Host-authgate_login"));
        let wrong = [("csrf", page.csrf()), ("id", "kim".into()), ("password", "not the password".into())];
        let wrong: Vec<(&str, &str)> = wrong.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let refused = send(&router, post("/login", &login, &wrong)).await;
        assert!(refused.body.contains(r#"<p class="error">Wrong &lt;i&gt;credentials&lt;/i&gt;.</p>"#), "{}", refused.body);
        assert!(!refused.body.contains("<i>"), "{}", refused.body);

        // 임시 비밀번호로 들어가면 처음 설정 화면이다: 자리에 값이 들어가고, 값과 글 모두 이스케이프된다.
        // 실패한 뒤에도 같은 로그인 쿠키와 그 쿠키에 묶인 토큰을 쓴다.
        let right = [("csrf", refused.csrf()), ("id", "kim".into()), ("password", password)];
        let right: Vec<(&str, &str)> = right.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let entered = send(&router, post("/login", &login, &right)).await;
        assert_eq!(entered.status, StatusCode::SEE_OTHER, "{}", entered.body);
        let session = format!("__Host-authgate_session={}", entered.cookie("__Host-authgate_session"));
        let account = send(&router, get_req("/account", Some(&session))).await;
        assert!(account.body.contains("<p>Welcome Kim &lt;K&gt; (kim), finish &lt;setup&gt; first.</p>"), "{}", account.body);
        assert!(account.body.contains(&format!("New password (at least {MIN_PASSWORD_CHARS} characters)<input")), "{}", account.body);
        assert!(account.body.contains("<h1>처음 설정</h1>"), "{}", account.body);
    }

    #[tokio::test]
    async fn anonymous_visits_create_no_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(FileStore::new(dir.path()).unwrap());
        let clock = Arc::new(TestClock::new(1_000_000_020));
        let config = Config {
            app_name: "Demo".into(),
            public_url: "https://h.example".into(),
            resource_path: "/mcp".into(),
            roles: vec![("member".into(), Vec::new())],
            ..Default::default()
        };
        let gate = Gate::open_with(config, store, clock.clone()).unwrap();
        gate.admin().add_account("kim", "김", "kim@h.example", "member").unwrap();
        let password = "correct horse battery";
        gate.accounts().change_password("kim", password).unwrap();
        let setup = gate.accounts().begin_totp("kim").unwrap();
        let code = totp_code(&setup.secret, clock.now() / 30).unwrap();
        gate.accounts().confirm_totp("kim", &setup.secret, &code).unwrap();
        let router = gate.router();
        let flood = || async {
            for _ in 0..1000 {
                assert_eq!(send(&router, get_req("/login", None)).await.status, StatusCode::OK);
            }
        };

        flood().await;
        assert_eq!(gate.sessions().len(), 0);

        let page = send(&router, get_req("/login", None)).await;
        let login = format!("__Host-authgate_login={}", page.cookie("__Host-authgate_login"));
        let form = [("csrf", page.csrf()), ("id", "kim".into()), ("password", password.into())];
        let form: Vec<(&str, &str)> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let reply = send(&router, post("/login", &login, &form)).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER);
        let session = format!("__Host-authgate_session={}", reply.cookie("__Host-authgate_session"));
        assert_eq!(gate.sessions().len(), 1);

        flood().await;
        assert_eq!(gate.sessions().len(), 1);

        clock.advance(30);
        let page = send(&router, get_req("/login/totp", Some(&session))).await;
        assert_eq!(page.status, StatusCode::OK);
        let code = totp_code(&setup.secret, clock.now() / 30).unwrap();
        let csrf = page.csrf();
        let form = [("csrf", csrf.as_str()), ("code", code.as_str())];
        let reply = send(&router, post("/login/totp", &session, &form)).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER);
        assert_eq!(reply.headers[header::LOCATION], "/account");
    }

    /// 같은 계정의 두 세션이 비밀번호를 바꾸거나 TOTP 를 등록할 때, 먼저 저장한 쪽이 같은 계정 잠금 안에서 다른 세션을
    /// 지운다. 그래서 뒤의 세션이 그 저장 뒤에 준비한 변경(옛 화면에서 "첫 로그인"으로 본 것)은 저장되지 않는다.
    /// 틀린 OTP 코드로는 다른 세션을 지우지 않는다.
    #[test]
    fn the_first_saved_change_ends_the_accounts_other_sessions_in_the_same_step() {
        use crate::accounts::{ChangeError, HashSlot, LoginStep};
        use crate::session::{Entry, Stage};
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(FileStore::new(dir.path()).unwrap());
        let clock = Arc::new(TestClock::new(1_000_000_020));
        let config = Config {
            app_name: "Demo".into(),
            public_url: "https://h.example".into(),
            resource_path: "/mcp".into(),
            roles: vec![("member".into(), Vec::new())],
            ..Default::default()
        };
        let gate = Gate::open_with(config, store, clock.clone()).unwrap();
        gate.admin().add_account("kim", "김", "kim@h.example", "member").unwrap();
        let start = |stage| gate.sessions().start(None, Entry::new(&gate, "kim", stage), clock.now());
        let (first, second) = (start(Stage::Setup), start(Stage::Setup));
        let slot = || HashSlot::acquire_blocking().unwrap();
        let accounts = gate.accounts();

        let change = accounts.prepare_password_change(&slot(), "kim", None, "first long password").unwrap();
        accounts.commit_password_change(change, || claim_session(&gate, &first, "kim")).unwrap();
        assert!(gate.sessions().holds(&first, "kim", clock.now()));
        assert!(!gate.sessions().holds(&second, "kim", clock.now()), "다른 세션이 저장과 함께 지워지지 않았다");
        // 두 번째 세션이 그 뒤에 지금 비밀번호를 묻지 않는 변경을 준비해도 저장되지 않는다.
        let late = accounts.prepare_password_change(&slot(), "kim", None, "second long password").unwrap();
        assert_eq!(accounts.commit_password_change(late, || claim_session(&gate, &second, "kim")), Err(ChangeError::Stale));
        assert_eq!(accounts.check_password("kim", "first long password"), Ok(LoginStep::NeedSetup));
        assert_eq!(accounts.check_password("kim", "second long password"), Err(crate::accounts::LoginError::Invalid));

        // TOTP 등록: 틀린 코드는 다른 세션을 남기고, 맞는 코드로 등록하면 같은 단계에서 지운다.
        let other = start(Stage::Setup);
        let setup = accounts.begin_totp("kim").unwrap();
        let wrong = if totp_code(&setup.secret, clock.now() / 30).unwrap() == "000000" { "111111" } else { "000000" };
        assert!(accounts.confirm_totp_while("kim", &setup.secret, wrong, || claim_session(&gate, &first, "kim")).is_err());
        assert!(gate.sessions().holds(&other, "kim", clock.now()), "틀린 코드로 다른 세션을 지웠다");
        let code = totp_code(&setup.secret, clock.now() / 30).unwrap();
        accounts.confirm_totp_while("kim", &setup.secret, &code, || claim_session(&gate, &first, "kim")).unwrap();
        assert!(!gate.sessions().holds(&other, "kim", clock.now()));
        assert!(gate.sessions().holds(&first, "kim", clock.now()));
    }

    #[test]
    fn escape_covers_html_specials() {
        assert_eq!(escape(r#"<a href="x">'&'</a>"#), "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;");
        assert_eq!(escape("한글 그대로"), "한글 그대로");
    }

    #[test]
    fn next_must_stay_on_this_server() {
        for good in ["/", "/account", "/oauth/authorize?client_id=a&state=%20"] {
            assert_eq!(safe_next(Some(good)), good);
        }
        for bad in [
            None,
            Some(""),
            Some("https://evil.example"),
            Some("//evil.example"),
            Some("/\\evil.example"),
            Some("/\t/evil.example"),
            Some("/a b"),
            Some("/한글"),
            Some("account"),
        ] {
            assert_eq!(safe_next(bad), "/account", "{bad:?}");
        }
    }

    #[test]
    fn destination_is_scheme_and_host() {
        assert_eq!(destination("https://app.example/cb?x=1"), "https://app.example");
        assert_eq!(destination("http://127.0.0.1:5123/cb"), "http://127.0.0.1:5123");
        assert_eq!(destination("cursor://auth/cb"), "cursor://auth");
    }
}
