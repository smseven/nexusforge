//! HTTP 면: 메타데이터, 등록·토큰·폐기 엔드포인트, bearer 검사, 공개 주소 경계.
//!
//! [`Gate::router`] 는 기계가 부르는 엔드포인트와 브라우저 페이지([`crate::pages`])를,
//! [`Gate::protect`] 는 bearer 검사를,
//! [`Gate::host_guard`] 는 공개 주소의 경계(`Host`, `Origin`, 본문 한도, 보안 헤더)를 맡는다.
//! 토큰·코드·verifier 는 토큰 응답 본문 말고는 어디에도 싣지 않는다. CORS 헤더는 내지 않는다.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use axum::body::{to_bytes, Body, HttpBody};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::header::{self, HeaderName, HeaderValue};
use axum::http::{Extensions, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use http_body_util::Limited;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::accounts::{Accounts, Admin};
use crate::oauth::{OAuth, OAuthError};
use crate::pages;
use crate::session::Sessions;
use crate::secret::{Clock, SystemClock};
use crate::store::{FileStore, Store};
use crate::Config;

/// 공개 라우터가 받는 요청 본문의 최대 크기(바이트).
const BODY_LIMIT: usize = 1 << 20;
/// 접속 주소 하나가 1분에 토큰·폐기 엔드포인트를 부를 수 있는 횟수.
const TOKEN_REQUESTS_PER_MINUTE: usize = 60;
/// 접속 주소 하나가 1분에 로그인(비밀번호, TOTP)을 시도할 수 있는 횟수.
const LOGIN_ATTEMPTS_PER_MINUTE: usize = 10;

/// 인증 서버 하나. 복제해도 같은 상태를 가리킨다.
#[derive(Clone)]
pub struct Gate(Arc<Inner>);

struct Inner {
    config: Config,
    clock: Arc<dyn Clock>,
    accounts: Arc<Accounts>,
    oauth: Arc<OAuth>,
    /// 접속 주소 → 지난 1분 동안 토큰·폐기 엔드포인트를 부른 시각.
    token_hits: Mutex<HashMap<String, Vec<u64>>>,
    /// 접속 주소 → 지난 1분 동안 로그인을 시도한 시각.
    login_hits: Mutex<HashMap<String, Vec<u64>>>,
    /// 브라우저 세션. 메모리에만 둔다. 관리 함수([`Admin`])도 같은 표를 쥔다.
    sessions: Arc<Sessions>,
}

/// bearer 검사를 통과한 호출자. [`Gate::protect`] 가 요청의 extensions 에 넣는다.
#[derive(Clone, Debug)]
pub struct Identity {
    pub account_id: String,
    pub name: String,
    pub email: String,
    pub role: String,
    pub client_id: String,
    /// 토큰의 스코프 중 계정의 지금 역할이 허용하는 것.
    pub scopes: Vec<String>,
}

impl Identity {
    /// 이 스코프를 가졌는가. 스코프 검사는 앱이 이것으로 한다.
    pub fn has(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }
}

impl Gate {
    /// `config.data_dir` 의 [`FileStore`] 와 시스템 시계로 연다.
    pub fn open(config: Config) -> Result<Gate> {
        let store = Arc::new(FileStore::new(&config.data_dir)?);
        Self::open_with(config, store, Arc::new(SystemClock))
    }

    /// 저장소와 시계를 골라 연다. 설정이 잘못되었으면 오류다.
    pub fn open_with(
        mut config: Config,
        store: Arc<dyn Store>,
        clock: Arc<dyn Clock>,
    ) -> Result<Gate> {
        config.validate()?;
        let accounts = Arc::new(Accounts::new(store, clock.clone()).with_issuer(&config.app_name));
        let oauth = Arc::new(OAuth::new(accounts.ledger(), clock.clone(), config.clone()));
        Ok(Gate(Arc::new(Inner {
            config,
            clock,
            accounts,
            oauth,
            token_hits: Mutex::new(HashMap::new()),
            login_hits: Mutex::new(HashMap::new()),
            sessions: Arc::new(Sessions::default()),
        })))
    }

    /// 메타데이터(RFC 8414, RFC 9728), `/oauth/register`, `/oauth/token`, `/oauth/revoke` 와
    /// 브라우저 페이지(`/login`, `/login/totp`, `/account`, `/logout`, `/oauth/authorize`,
    /// `/authgate.css`).
    pub fn router(&self) -> Router {
        let resource_metadata =
            format!("/.well-known/oauth-protected-resource{}", self.0.config.resource_path);
        let machine = Router::new()
            .route("/.well-known/oauth-authorization-server", get(server_metadata))
            .route("/.well-known/oauth-protected-resource", get(resource_metadata_doc))
            .route(&resource_metadata, get(resource_metadata_doc))
            .route("/oauth/register", post(register))
            .route("/oauth/token", post(token))
            .route("/oauth/revoke", post(revoke));
        pages::routes(machine).with_state(self.clone())
    }

    /// `inner` 의 모든 요청에 유효한 bearer 토큰을 요구하고, 통과하면 [`Identity`] 를
    /// extensions 에 넣는다. `Authorization` 헤더는 안쪽에 넘기지 않는다.
    pub fn protect(&self, inner: Router) -> Router {
        inner.layer(middleware::from_fn_with_state(self.clone(), bearer))
    }

    /// `Host`·`Origin` 이 공개 주소와 같은지 보고, 1MB 넘는 본문을 413 으로 막고, 모든 응답에
    /// `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin` 을 붙인다.
    pub fn host_guard(&self, inner: Router) -> Router {
        inner.layer(middleware::from_fn_with_state(self.clone(), boundary))
    }

    /// 계정과 토큰 묶음 관리.
    pub fn admin(&self) -> Admin {
        let roles = self.0.config.roles.iter().map(|(role, _)| role.clone()).collect();
        Admin::new(self.0.accounts.clone(), roles)
            .with_oauth(self.0.oauth.clone())
            .with_sessions(self.0.sessions.clone())
    }

    /// [`Config::validate`] 를 마친 설정.
    pub fn config(&self) -> &Config {
        &self.0.config
    }

    /// 앱(host application)의 일을 authgate 의 감사 기록에 한 줄 남긴다. 시각은 Gate 의 시계로 적는다.
    /// 비밀번호·토큰·코드 같은 비밀값은 `detail` 에 넣지 않는다. 쓰지 못해도 authgate 의 다른 기록처럼 무시한다.
    pub fn audit(&self, kind: &str, account_id: Option<&str>, detail: Option<&str>) {
        self.0.oauth.audit(kind, account_id, None, None, detail);
    }

    pub(crate) fn accounts(&self) -> &Arc<Accounts> {
        &self.0.accounts
    }

    pub(crate) fn oauth(&self) -> &Arc<OAuth> {
        &self.0.oauth
    }

    pub(crate) fn clock(&self) -> &Arc<dyn Clock> {
        &self.0.clock
    }

    pub(crate) fn sessions(&self) -> &Sessions {
        &self.0.sessions
    }

    /// 요청의 접속 주소. 소켓 주소는 `ConnectInfo<SocketAddr>` 가 있을 때만 안다.
    pub(crate) fn addr_of(&self, headers: &HeaderMap, extensions: &Extensions) -> String {
        let socket = extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0);
        client_addr(headers, socket, self.0.config.trusted_proxy)
    }

    /// 토큰·폐기 엔드포인트의 접속 주소별 한도를 하나 쓴다. 넘었으면 거짓. IPv6 는 /64 하나를 한 주소로 센다.
    fn allow_token_request(&self, addr: &str) -> bool {
        self.within_limit(&self.0.token_hits, &limit_key(addr), TOKEN_REQUESTS_PER_MINUTE)
    }

    /// 로그인 시도의 접속 주소별 한도를 하나 쓴다. 넘었으면 거짓. IPv6 는 /64 하나를 한 주소로 센다.
    pub(crate) fn allow_login_attempt(&self, addr: &str) -> bool {
        self.within_limit(&self.0.login_hits, &limit_key(addr), LOGIN_ATTEMPTS_PER_MINUTE)
    }

    /// 지난 1분 동안 `addr` 가 `limit` 번 미만 썼으면 한 번을 쓰고 참.
    fn within_limit(&self, hits: &Mutex<HashMap<String, Vec<u64>>>, addr: &str, limit: usize) -> bool {
        let now = self.clock().now();
        let mut hits = hits.lock().unwrap_or_else(|e| e.into_inner());
        hits.retain(|_, times| {
            times.retain(|t| now.saturating_sub(*t) < 60);
            !times.is_empty()
        });
        let times = hits.entry(addr.to_string()).or_default();
        if times.len() >= limit {
            return false;
        }
        times.push(now);
        true
    }

    /// 액세스 토큰의 주인. 토큰이 틀렸거나 계정이 없거나 비활성이면 `None`.
    fn identify(&self, access_token: &str) -> Option<Identity> {
        let verified = self.oauth().verify(access_token)?;
        let account = self.accounts().get(&verified.account_id)?;
        Some(Identity {
            account_id: account.id,
            name: account.name,
            email: account.email,
            role: account.role,
            client_id: verified.client_id,
            scopes: verified.scopes,
        })
    }

    /// 401 과 RFC 9728 의 `resource_metadata` 를 담은 `WWW-Authenticate`.
    fn challenge(&self, presented: bool) -> Response {
        let mut value = format!(
            r#"Bearer resource_metadata="{}/.well-known/oauth-protected-resource""#,
            self.0.config.public_url
        );
        if presented {
            value.push_str(r#", error="invalid_token""#);
        }
        let mut response = StatusCode::UNAUTHORIZED.into_response();
        if let Ok(value) = HeaderValue::from_str(&value) {
            response.headers_mut().insert(header::WWW_AUTHENTICATE, value);
        }
        response
    }
}

/// 주소별 한도를 셀 때의 열쇠. IPv6 주소는 앞 64비트(`/64`, 한 회선이 흔히 받는 크기)로 묶고,
/// IPv4 를 담은 IPv6 주소(`::ffff:a.b.c.d`)는 그 IPv4 로 센다. IP 주소가 아니면 받은 그대로다.
pub fn limit_key(addr: &str) -> String {
    match addr.parse::<IpAddr>() {
        Ok(IpAddr::V6(v6)) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let s = v6.segments();
                format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
            }
        },
        Ok(IpAddr::V4(v4)) => v4.to_string(),
        Err(_) => addr.to_string(),
    }
}

/// 접속 주소. `trusted_proxy` 일 때만 `X-Forwarded-For` 를 본다: 헤더가 여럿이면 마지막 헤더의,
/// 그 안에서도 마지막 값(바로 앞의 프록시가 붙인 값)을 쓴다. 그 값이 IP 주소가 아니거나 없으면
/// 소켓 주소를 쓴다. 둘 다 없으면 `"unknown"`.
pub fn client_addr(headers: &HeaderMap, socket: Option<SocketAddr>, trusted_proxy: bool) -> String {
    if trusted_proxy {
        let forwarded = headers
            .get_all("x-forwarded-for")
            .iter()
            .next_back()
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').next())
            .and_then(|v| v.trim().parse::<IpAddr>().ok());
        if let Some(ip) = forwarded {
            return ip.to_string();
        }
    }
    socket.map_or_else(|| "unknown".to_string(), |s| s.ip().to_string())
}

/// 동기 저장소 일을 블로킹 스레드에서 한다. 스레드가 죽었으면 `None`.
pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok()
}

/// 토큰·등록 응답에 붙이는 캐시 금지 헤더.
fn no_store(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    response
}

/// RFC 형식의 오류 응답(`error`, `error_description`).
fn oauth_error(code: &str, description: &str) -> Response {
    let status = match code {
        "invalid_client" => StatusCode::UNAUTHORIZED,
        "temporarily_unavailable" => StatusCode::TOO_MANY_REQUESTS,
        "server_error" => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::BAD_REQUEST,
    };
    let body = json!({ "error": code, "error_description": description });
    no_store((status, Json(body)).into_response())
}

impl IntoResponse for OAuthError {
    fn into_response(self) -> Response {
        oauth_error(self.code, &self.description)
    }
}

fn busy() -> Response {
    oauth_error("server_error", "request could not be processed")
}

async fn server_metadata(State(gate): State<Gate>) -> Json<Value> {
    let config = gate.config();
    let base = &config.public_url;
    let scopes: Vec<&str> = config.scopes.iter().map(|(name, _)| name.as_str()).collect();
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "registration_endpoint": format!("{base}/oauth/register"),
        "revocation_endpoint": format!("{base}/oauth/revoke"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": scopes,
    }))
}

async fn resource_metadata_doc(State(gate): State<Gate>) -> Json<Value> {
    let config = gate.config();
    let scopes: Vec<&str> = config.scopes.iter().map(|(name, _)| name.as_str()).collect();
    Json(json!({
        "resource": config.resource(),
        "authorization_servers": [config.public_url],
        "scopes_supported": scopes,
        "bearer_methods_supported": ["header"],
    }))
}

/// 등록 요청(RFC 7591). 모르는 칸은 무시한다.
#[derive(Deserialize)]
struct Registration {
    #[serde(default)]
    client_name: Option<String>,
    #[serde(default)]
    redirect_uris: Vec<String>,
    #[serde(default)]
    token_endpoint_auth_method: Option<String>,
    #[serde(default)]
    grant_types: Option<Vec<String>>,
    #[serde(default)]
    response_types: Option<Vec<String>>,
}

async fn register(State(gate): State<Gate>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let addr = gate.addr_of(&parts.headers, &parts.extensions);
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return oauth_error("invalid_client_metadata", "request body could not be read");
    };
    let Ok(asked) = serde_json::from_slice::<Registration>(&bytes) else {
        return oauth_error("invalid_client_metadata", "body must be a JSON client metadata object");
    };
    if asked.token_endpoint_auth_method.as_deref().is_some_and(|m| m != "none") {
        return oauth_error("invalid_client_metadata", "only public clients (none) are supported");
    }
    let grants_ok = asked.grant_types.iter().flatten().all(|g| {
        g == "authorization_code" || g == "refresh_token"
    });
    let responses_ok = asked.response_types.iter().flatten().all(|r| r == "code");
    if !grants_ok || !responses_ok {
        return oauth_error("invalid_client_metadata", "unsupported grant_types or response_types");
    }
    let name = asked.client_name.unwrap_or_default();
    let uris = asked.redirect_uris;
    let oauth = gate.oauth().clone();
    let Some(result) = blocking(move || oauth.register(&name, &uris, &addr)).await else {
        return busy();
    };
    let client = match result {
        Ok(client) => client,
        Err(e) => return e.into_response(),
    };
    let body = json!({
        "client_id": client.client_id,
        "client_id_issued_at": client.created_at,
        "client_name": client.client_name,
        "redirect_uris": client.redirect_uris,
        "token_endpoint_auth_method": "none",
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
    });
    no_store((StatusCode::CREATED, Json(body)).into_response())
}

/// `application/x-www-form-urlencoded` 본문의 매개변수. 같은 이름이 두 번 오면 거절한다.
async fn read_form(request: Request) -> Result<HashMap<String, String>, Response> {
    let invalid = |why: &str| oauth_error("invalid_request", why);
    let (parts, body) = request.into_parts();
    let is_form = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/x-www-form-urlencoded"));
    if !is_form {
        return Err(invalid("body must be application/x-www-form-urlencoded"));
    }
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return Err(invalid("request body could not be read"));
    };
    let Ok(pairs) = serde_urlencoded::from_bytes::<Vec<(String, String)>>(&bytes) else {
        return Err(invalid("body is not a valid form"));
    };
    let mut params = HashMap::new();
    for (name, value) in pairs {
        if params.insert(name, value).is_some() {
            return Err(invalid("a parameter is repeated"));
        }
    }
    Ok(params)
}

async fn token(State(gate): State<Gate>, request: Request) -> Response {
    let addr = gate.addr_of(request.headers(), request.extensions());
    if !gate.allow_token_request(&addr) {
        return oauth_error("temporarily_unavailable", "too many token requests from this address");
    }
    let mut params = match read_form(request).await {
        Ok(params) => params,
        Err(response) => return response,
    };
    let mut take = |name: &str| params.remove(name).filter(|v| !v.is_empty());
    let grant_type = take("grant_type");
    let oauth = gate.oauth().clone();
    let result = match grant_type.as_deref() {
        None => return oauth_error("invalid_request", "grant_type is required"),
        Some("authorization_code") => {
            let (Some(code), Some(redirect_uri), Some(client_id), Some(verifier)) =
                (take("code"), take("redirect_uri"), take("client_id"), take("code_verifier"))
            else {
                return oauth_error(
                    "invalid_request",
                    "code, redirect_uri, client_id and code_verifier are required",
                );
            };
            let resource = take("resource");
            blocking(move || {
                oauth.exchange_code(
                    &code,
                    &client_id,
                    &redirect_uri,
                    &verifier,
                    resource.as_deref(),
                )
            })
            .await
        }
        Some("refresh_token") => {
            let (Some(refresh_token), Some(client_id)) = (take("refresh_token"), take("client_id"))
            else {
                return oauth_error("invalid_request", "refresh_token and client_id are required");
            };
            blocking(move || oauth.refresh(&refresh_token, &client_id)).await
        }
        Some(_) => {
            return oauth_error("unsupported_grant_type", "grant_type is not supported");
        }
    };
    match result {
        None => busy(),
        Some(Err(e)) => e.into_response(),
        Some(Ok(set)) => no_store(
            Json(json!({
                "access_token": set.access_token,
                "token_type": "Bearer",
                "expires_in": set.expires_in,
                "refresh_token": set.refresh_token,
                "scope": set.scope,
            }))
            .into_response(),
        ),
    }
}

/// RFC 7009. 토큰이 있었든 없었든 200 이다.
async fn revoke(State(gate): State<Gate>, request: Request) -> Response {
    let addr = gate.addr_of(request.headers(), request.extensions());
    if !gate.allow_token_request(&addr) {
        return oauth_error("temporarily_unavailable", "too many requests from this address");
    }
    let mut params = match read_form(request).await {
        Ok(params) => params,
        Err(response) => return response,
    };
    let Some(token) = params.remove("token").filter(|t| !t.is_empty()) else {
        return oauth_error("invalid_request", "token is required");
    };
    let oauth = gate.oauth().clone();
    if blocking(move || oauth.revoke(&token)).await.is_none() {
        return busy();
    }
    no_store(StatusCode::OK.into_response())
}

/// `Authorization: Bearer <토큰>` 의 토큰. 헤더가 없으면 `Ok(None)`, 모양이 틀리면 `Err`.
fn bearer_token(headers: &HeaderMap) -> Result<Option<String>, ()> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let Some(value) = values.next() else { return Ok(None) };
    if values.next().is_some() {
        return Err(());
    }
    let value = value.to_str().map_err(|_| ())?;
    let (scheme, token) = value.split_once(' ').ok_or(())?;
    let token = token.trim();
    let b64token = |c: char| c.is_ascii_alphanumeric() || "-._~+/=".contains(c);
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() || !token.chars().all(b64token)
    {
        return Err(());
    }
    Ok(Some(token.to_string()))
}

async fn bearer(State(gate): State<Gate>, mut request: Request, next: Next) -> Response {
    let token = match bearer_token(request.headers()) {
        Ok(Some(token)) => token,
        Ok(None) => return gate.challenge(false),
        Err(()) => return gate.challenge(true),
    };
    let checker = gate.clone();
    let Some(identity) = blocking(move || checker.identify(&token)).await.flatten() else {
        return gate.challenge(true);
    };
    request.headers_mut().remove(header::AUTHORIZATION);
    request.extensions_mut().insert(identity);
    next.run(request).await
}

async fn boundary(State(gate): State<Gate>, request: Request, next: Next) -> Response {
    let mut response = match admit(&gate, request) {
        Ok(request) => next.run(request).await,
        Err(status) => status.into_response(),
    };
    let headers = response.headers_mut();
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static(pages::REFERRER_POLICY),
    );
    response
}

/// 공개 주소의 경계를 지나는 요청인가. 지나면 본문에 1MB 한도를 씌워 돌려준다.
fn admit(gate: &Gate, request: Request) -> Result<Request, StatusCode> {
    let public_url = &gate.config().public_url;
    let authority = public_url.split_once("://").map_or("", |(_, a)| a);
    let headers = request.headers();
    let mut hosts = headers.get_all(header::HOST).iter();
    let host = match (hosts.next(), hosts.next()) {
        (Some(host), None) => host.to_str().ok(),
        (None, _) => request.uri().authority().map(|a| a.as_str()),
        (Some(_), Some(_)) => None,
    };
    // 공개 주소는 정규화돼 있다(소문자, 기본 포트 없음). `Host: h:443` 도 같은 주소로 본다.
    let scheme = public_url.split_once("://").map_or("", |(s, _)| s);
    let same = host.and_then(|h| crate::normalized_authority(scheme, h)).is_some_and(|h| h == authority);
    if !same {
        return Err(StatusCode::FORBIDDEN);
    }
    for origin in headers.get_all(header::ORIGIN) {
        if origin.as_bytes() != public_url.as_bytes() {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let limit = BODY_LIMIT as u64;
    if declared.is_some_and(|n| n > limit) || request.body().size_hint().lower() > limit {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    Ok(request.map(|body| Body::new(Limited::new(body, BODY_LIMIT))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oauth::AuthRequest;
    use crate::secret::TestClock;
    use crate::store::FileStore;
    use axum::body::{to_bytes, Body, Bytes};
    use axum::http::{header, Request, StatusCode};
    use axum::routing::{get, post};
    use axum::Extension;
    use serde_json::Value;
    use tower::ServiceExt;

    const PUBLIC: &str = "https://h.example";
    const REDIRECT: &str = "https://app.example/cb";
    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    const FORM: &str = "application/x-www-form-urlencoded";

    struct Fixture {
        _dir: tempfile::TempDir,
        gate: Gate,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(FileStore::new(dir.path()).unwrap());
        let clock = Arc::new(TestClock::new(1_000_000_000));
        let config = Config {
            app_name: "Demo".into(),
            public_url: format!("{PUBLIC}/"),
            resource_path: "/mcp".into(),
            data_dir: dir.path().to_path_buf(),
            scopes: vec![("demo:read".into(), "읽기".into()), ("demo:run".into(), "실행".into())],
            roles: vec![
                ("member".into(), vec!["demo:read".into(), "demo:run".into()]),
                ("viewer".into(), vec!["demo:read".into()]),
            ],
            ..Default::default()
        };
        let gate = Gate::open_with(config, store, clock.clone()).unwrap();
        gate.admin().add_account("kim", "김", "kim@h.example", "member").unwrap();
        // 처음 설정(비밀번호 변경, TOTP 등록)을 마친 계정만 토큰을 받는다.
        gate.accounts().change_password("kim", "correct horse battery").unwrap();
        let setup = gate.accounts().begin_totp("kim").unwrap();
        let code = crate::accounts::totp_code(&setup.secret, clock.now() / 30).unwrap();
        gate.accounts().confirm_totp("kim", &setup.secret, &code).unwrap();
        Fixture { _dir: dir, gate }
    }

    struct Reply {
        status: StatusCode,
        headers: HeaderMap,
        body: Bytes,
    }

    impl Reply {
        fn json(&self) -> Value {
            serde_json::from_slice(&self.body).unwrap_or(Value::Null)
        }

        fn header(&self, name: &str) -> &str {
            self.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default()
        }
    }

    async fn send(router: &Router, request: Request<Body>) -> Reply {
        let response = router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        Reply { status, headers, body }
    }

    #[test]
    fn app_events_land_in_the_audit_log() {
        let fx = fixture();
        fx.gate.audit("app.event", Some("kim"), Some("item-1"));
        fx.gate.audit("app.other", None, None);
        let text = std::fs::read_to_string(fx._dir.path().join("audit.jsonl")).unwrap();
        let entries: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let event = entries.iter().find(|e| e["kind"] == "app.event").expect("앱의 기록이 있어야 한다");
        assert_eq!(event["account_id"], "kim");
        assert_eq!(event["detail"], "item-1");
        assert_eq!(event["at"], 1_000_000_000u64, "Gate 의 시계로 적는다");
        let other = entries.iter().find(|e| e["kind"] == "app.other").unwrap();
        assert!(other.get("account_id").is_none_or(Value::is_null), "{other}");
    }

    fn get_req(uri: &str) -> Request<Body> {
        Request::get(uri).body(Body::empty()).unwrap()
    }

    fn post_req(uri: &str, content_type: &str, body: impl Into<Body>) -> Request<Body> {
        Request::post(uri).header(header::CONTENT_TYPE, content_type).body(body.into()).unwrap()
    }

    async fn register(router: &Router) -> Reply {
        let body = format!(r#"{{"client_name":"앱","redirect_uris":["{REDIRECT}"]}}"#);
        send(router, post_req("/oauth/register", "application/json", body)).await
    }

    /// 등록부터 토큰까지. 동의는 HTTP 없이 `OAuth` 로 바로 한다.
    async fn tokens(f: &Fixture, router: &Router) -> (String, Value) {
        let client_id = register(router).await.json()["client_id"].as_str().unwrap().to_string();
        let req = AuthRequest {
            client_id: client_id.clone(),
            redirect_uri: REDIRECT.into(),
            code_challenge: CHALLENGE.into(),
            code_challenge_method: "S256".into(),
            scope: None,
            state: None,
            resource: None,
        };
        let oauth = f.gate.oauth();
        let checked = oauth.check(&req, "member").unwrap();
        let code = oauth.issue_code(&req, "kim", &checked.scopes);
        let form = serde_urlencoded::to_string([
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", REDIRECT),
            ("client_id", client_id.as_str()),
            ("code_verifier", VERIFIER),
            ("resource", "https://h.example/mcp"),
        ])
        .unwrap();
        let reply = send(router, post_req("/oauth/token", FORM, form)).await;
        assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
        assert_eq!(reply.header("cache-control"), "no-store");
        let json = reply.json();
        assert_eq!(json["token_type"], "Bearer");
        assert_eq!(json["scope"], "demo:read demo:run");
        (client_id, json)
    }

    #[tokio::test]
    async fn metadata() {
        let f = fixture();
        let router = f.gate.router();
        let reply = send(&router, get_req("/.well-known/oauth-authorization-server")).await;
        assert_eq!(reply.status, StatusCode::OK);
        let meta = reply.json();
        assert_eq!(meta["issuer"], PUBLIC);
        for key in [
            "issuer",
            "authorization_endpoint",
            "token_endpoint",
            "registration_endpoint",
            "revocation_endpoint",
        ] {
            assert!(meta[key].as_str().unwrap().starts_with(PUBLIC), "{key}");
        }
        assert_eq!(meta["code_challenge_methods_supported"], serde_json::json!(["S256"]));
        assert_eq!(meta["token_endpoint_auth_methods_supported"], serde_json::json!(["none"]));
        assert_eq!(
            meta["grant_types_supported"],
            serde_json::json!(["authorization_code", "refresh_token"])
        );

        let root = send(&router, get_req("/.well-known/oauth-protected-resource")).await;
        let nested = send(&router, get_req("/.well-known/oauth-protected-resource/mcp")).await;
        assert_eq!(root.status, StatusCode::OK);
        assert_eq!(nested.status, StatusCode::OK);
        assert_eq!(root.body, nested.body);
        let resource = root.json();
        assert_eq!(resource["resource"], f.gate.config().resource());
        assert_eq!(resource["authorization_servers"], serde_json::json!([PUBLIC]));
        assert_eq!(resource["scopes_supported"], serde_json::json!(["demo:read", "demo:run"]));
    }

    #[tokio::test]
    async fn token_endpoint_speaks_rfc_errors() {
        let f = fixture();
        let router = f.gate.router();
        let cases = [
            post_req("/oauth/token", "application/json", r#"{"grant_type":"refresh_token"}"#),
            post_req("/oauth/token", FORM, "code=abc"),
            post_req("/oauth/token", FORM, "grant_type=password&username=a"),
            post_req("/oauth/token", FORM, "grant_type=refresh_token&grant_type=refresh_token"),
            post_req("/oauth/token", FORM, "grant_type=authorization_code&code=x"),
            post_req("/oauth/token", FORM, "grant_type=refresh_token&refresh_token=x&client_id=y"),
            post_req("/oauth/token", FORM, "%zz=%%&&="),
            Request::post("/oauth/token").body(Body::empty()).unwrap(),
        ];
        let expected = [
            "invalid_request",
            "invalid_request",
            "unsupported_grant_type",
            "invalid_request",
            "invalid_request",
            "invalid_grant",
            "invalid_request",
            "invalid_request",
        ];
        for (request, want) in cases.into_iter().zip(expected) {
            let reply = send(&router, request).await;
            assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{want}: {:?}", reply.body);
            assert_eq!(reply.json()["error"], want);
            assert!(reply.json()["error_description"].is_string());
            assert_eq!(reply.header("cache-control"), "no-store");
        }
    }

    #[tokio::test]
    async fn register_returns_a_public_client() {
        let f = fixture();
        let router = f.gate.router();
        let reply = register(&router).await;
        assert_eq!(reply.status, StatusCode::CREATED);
        assert_eq!(reply.header("cache-control"), "no-store");
        let client = reply.json();
        assert!(client["client_id"].as_str().is_some_and(|id| !id.is_empty()));
        assert!(client.get("client_secret").is_none());
        assert_eq!(client["token_endpoint_auth_method"], "none");
        assert_eq!(client["redirect_uris"], serde_json::json!([REDIRECT]));

        let bad = [
            ("not json", "invalid_client_metadata"),
            (r#"{"redirect_uris":["http://a.example/cb"]}"#, "invalid_redirect_uri"),
            (
                r#"{"redirect_uris":["https://a.example/cb"],"token_endpoint_auth_method":"client_secret_basic"}"#,
                "invalid_client_metadata",
            ),
        ];
        for (body, want) in bad {
            let reply = send(&router, post_req("/oauth/register", "application/json", body)).await;
            assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(reply.json()["error"], want);
        }
    }

    #[tokio::test]
    async fn protect_rejects_missing_and_bad_tokens() {
        let f = fixture();
        let router = f.gate.router();
        let who = |Extension(id): Extension<Identity>| async move {
            format!("{} {} {} {}", id.account_id, id.name, id.role, id.has("demo:run"))
        };
        let app = router.clone().merge(f.gate.protect(Router::new().route("/mcp", get(who))));
        let metadata = format!(r#"resource_metadata="{PUBLIC}/.well-known/oauth-protected-resource""#);
        let with = |auth: &str| {
            Request::get("/mcp").header(header::AUTHORIZATION, auth).body(Body::empty()).unwrap()
        };

        let missing = send(&app, get_req("/mcp")).await;
        assert_eq!(missing.status, StatusCode::UNAUTHORIZED);
        assert_eq!(missing.header("www-authenticate"), format!("Bearer {metadata}"));
        for bad in ["Bearer nope", "Basic a2ltOnB3", "Bearer", "Bearer a b"] {
            let reply = send(&app, with(bad)).await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{bad}");
            let challenge = reply.header("www-authenticate");
            assert!(challenge.starts_with("Bearer "), "{challenge}");
            assert!(challenge.contains(&metadata), "{challenge}");
            assert!(challenge.contains(r#"error="invalid_token""#), "{challenge}");
        }

        let (_, set) = tokens(&f, &router).await;
        let access = set["access_token"].as_str().unwrap();
        let ok = send(&app, with(&format!("Bearer {access}"))).await;
        assert_eq!(ok.status, StatusCode::OK);
        assert_eq!(ok.body, "kim 김 member true");

        let revoke = format!("token={}", set["refresh_token"].as_str().unwrap());
        let reply = send(&router, post_req("/oauth/revoke", FORM, revoke)).await;
        assert_eq!(reply.status, StatusCode::OK);
        let reply = send(&router, post_req("/oauth/revoke", FORM, "token=unknown")).await;
        assert_eq!(reply.status, StatusCode::OK);
        let gone = send(&app, with(&format!("Bearer {access}"))).await;
        assert_eq!(gone.status, StatusCode::UNAUTHORIZED);

        let (_, set) = tokens(&f, &router).await;
        let access = set["access_token"].as_str().unwrap();
        f.gate.admin().set_disabled("kim", true).unwrap();
        let disabled = send(&app, with(&format!("Bearer {access}"))).await;
        assert_eq!(disabled.status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn refresh_through_the_endpoint_rotates() {
        let f = fixture();
        let router = f.gate.router();
        let (client_id, set) = tokens(&f, &router).await;
        assert_eq!(f.gate.admin().grants()[0].client_name, "앱");
        let form = serde_urlencoded::to_string([
            ("grant_type", "refresh_token"),
            ("refresh_token", set["refresh_token"].as_str().unwrap()),
            ("client_id", client_id.as_str()),
        ])
        .unwrap();
        let reply = send(&router, post_req("/oauth/token", FORM, form.clone())).await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_ne!(reply.json()["refresh_token"], set["refresh_token"]);
        let again = send(&router, post_req("/oauth/token", FORM, form)).await;
        assert_eq!(again.status, StatusCode::BAD_REQUEST);
        assert_eq!(again.json()["error"], "invalid_grant");
        assert!(f.gate.admin().grants().is_empty());
    }

    #[tokio::test]
    async fn host_guard() {
        let f = fixture();
        let inner = Router::new()
            .route("/x", get(|| async { "ok" }))
            .route("/x", post(|body: Bytes| async move { body.len().to_string() }));
        let app = f.gate.host_guard(inner);
        let build = |host: Option<&str>, origin: Option<&str>| {
            let mut b = Request::get("/x");
            if let Some(host) = host {
                b = b.header(header::HOST, host);
            }
            if let Some(origin) = origin {
                b = b.header(header::ORIGIN, origin);
            }
            b.body(Body::empty()).unwrap()
        };

        for (host, origin, want) in [
            (Some("h.example"), None, StatusCode::OK),
            (Some("H.Example"), Some(PUBLIC), StatusCode::OK),
            (Some("evil.example"), None, StatusCode::FORBIDDEN),
            (Some("h.example:8443"), None, StatusCode::FORBIDDEN),
            (Some("h.example:443"), None, StatusCode::OK),
            (Some("h.example:80"), None, StatusCode::FORBIDDEN),
            (Some("h.example:abc"), None, StatusCode::FORBIDDEN),
            (None, None, StatusCode::FORBIDDEN),
            (Some("h.example"), Some("https://evil.example"), StatusCode::FORBIDDEN),
            (Some("h.example"), Some("http://h.example"), StatusCode::FORBIDDEN),
            (Some("h.example"), Some("null"), StatusCode::FORBIDDEN),
        ] {
            let reply = send(&app, build(host, origin)).await;
            assert_eq!(reply.status, want, "{host:?} {origin:?}");
            assert_eq!(reply.header("x-content-type-options"), "nosniff");
            assert_eq!(reply.header("referrer-policy"), "same-origin");
            assert!(reply.headers.get("access-control-allow-origin").is_none());
        }

        let body = |len: usize| {
            Request::post("/x").header(header::HOST, "h.example").body(Body::from(vec![b'a'; len]))
        };
        let fits = send(&app, body(1 << 20).unwrap()).await;
        assert_eq!(fits.status, StatusCode::OK);
        assert_eq!(fits.body, (1usize << 20).to_string());
        let big = send(&app, body((1 << 20) + 1).unwrap()).await;
        assert_eq!(big.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(big.header("x-content-type-options"), "nosniff");
        let declared = Request::post("/x")
            .header(header::HOST, "h.example")
            .header(header::CONTENT_LENGTH, "2000000")
            .body(Body::from("a"))
            .unwrap();
        assert_eq!(send(&app, declared).await.status, StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn token_requests_are_limited_per_address() {
        let f = fixture();
        let router = f.gate.router();
        for _ in 0..60 {
            let reply = send(&router, post_req("/oauth/token", FORM, "grant_type=x")).await;
            assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        }
        let reply = send(&router, post_req("/oauth/revoke", FORM, "token=x")).await;
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(reply.json()["error"], "temporarily_unavailable");
    }

    #[test]
    fn client_addr_trusts_forwarded_only_when_told() {
        let socket: SocketAddr = "192.0.2.7:51000".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "203.0.113.9, 198.51.100.4".parse().unwrap());
        assert_eq!(client_addr(&headers, Some(socket), false), "192.0.2.7");
        assert_eq!(client_addr(&headers, Some(socket), true), "198.51.100.4");
        assert_eq!(client_addr(&headers, None, false), "unknown");
        assert_eq!(client_addr(&HeaderMap::new(), Some(socket), true), "192.0.2.7");
        headers.insert("x-forwarded-for", "not an address".parse().unwrap());
        assert_eq!(client_addr(&headers, Some(socket), true), "192.0.2.7");

        // 헤더가 여럿이면 마지막 헤더의 마지막 값(바로 앞 프록시가 붙인 값)을 쓴다.
        let mut many = HeaderMap::new();
        many.append("x-forwarded-for", "203.0.113.1".parse().unwrap());
        many.append("x-forwarded-for", "203.0.113.2, 198.51.100.5".parse().unwrap());
        assert_eq!(client_addr(&many, Some(socket), true), "198.51.100.5");
        assert_eq!(client_addr(&many, Some(socket), false), "192.0.2.7");
        many.append("x-forwarded-for", "garbage".parse().unwrap());
        assert_eq!(client_addr(&many, Some(socket), true), "192.0.2.7", "마지막 값이 주소가 아니면 앞의 값을 쓰지 않는다");
    }

    #[test]
    fn limits_group_ipv6_by_64_and_mapped_ipv4_as_ipv4() {
        assert_eq!(limit_key("2001:db8:1:2::1"), limit_key("2001:db8:1:2:ffff:ffff:ffff:9"));
        assert_ne!(limit_key("2001:db8:1:2::1"), limit_key("2001:db8:1:3::1"));
        assert_eq!(limit_key("::ffff:192.0.2.1"), "192.0.2.1");
        assert_eq!(limit_key("192.0.2.1"), "192.0.2.1");
        assert_eq!(limit_key("unknown"), "unknown");

        let f = fixture();
        for _ in 0..LOGIN_ATTEMPTS_PER_MINUTE {
            assert!(f.gate.allow_login_attempt("2001:db8:1:2::1"));
        }
        assert!(!f.gate.allow_login_attempt("2001:db8:1:2::abcd"), "같은 /64 의 다른 주소가 새 한도를 얻었다");
        assert!(f.gate.allow_login_attempt("2001:db8:1:3::1"));
        for _ in 0..LOGIN_ATTEMPTS_PER_MINUTE {
            assert!(f.gate.allow_login_attempt("192.0.2.1"));
        }
        assert!(!f.gate.allow_login_attempt("::ffff:192.0.2.1"));
        for _ in 0..TOKEN_REQUESTS_PER_MINUTE {
            assert!(f.gate.allow_token_request("2001:db8:9:9::1"));
        }
        assert!(!f.gate.allow_token_request("2001:db8:9:9::2"));
    }

    #[test]
    fn open_rejects_a_bad_config() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(FileStore::new(dir.path()).unwrap());
        let clock = Arc::new(TestClock::new(1));
        let config = Config {
            public_url: "http://h.example".into(),
            resource_path: "/mcp".into(),
            ..Default::default()
        };
        assert!(Gate::open_with(config, store, clock).is_err());
    }
}
