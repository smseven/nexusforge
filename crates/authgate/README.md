# authgate

어느 axum 앱에나 붙일 수 있는 계정·OAuth 2.1 인증 서버다.

- 계정: 관리자가 만들고, 사용자는 임시 비밀번호로 처음 로그인해 비밀번호를 바꾸고 TOTP 를 등록한다.
  비밀번호는 argon2id, TOTP 는 RFC 6238(SHA-1, 30초, 6자리)이다.
- OAuth 2.1: 동적 클라이언트 등록(RFC 7591, 공개 클라이언트만), 인가 코드 + PKCE(S256), 갱신 토큰
  회전과 재사용 감지, 폐기(RFC 7009), 메타데이터(RFC 8414, RFC 9728).
- bearer 검사 층, 쿠키 세션 추출기, CSRF, 서버가 그리는 페이지(스크립트 없음), 공개 주소 경계
  검사(`Host`, `Origin`, 본문 한도).

스코프와 역할 이름은 앱이 정한다. authgate 는 문자열로만 다룬다.

## 붙이는 법

```rust
use std::net::SocketAddr;

use authgate::{escape, Config, Gate, Identity, Session};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{any_service, get};
use axum::{Extension, Form, Router};

let gate = Gate::open(Config {
    app_name: "내 앱".into(),
    public_url: "https://app.example.com".into(),   // 앞단이 내주는 공개 주소. 경로 없이
    resource_path: "/mcp".into(),                   // 토큰의 대상(audience)
    data_dir: "/var/lib/my-app/auth".into(),        // 계정·클라이언트·토큰 파일을 두는 폴더
    scopes: vec![
        ("app:read".into(), "목록과 결과 읽기".into()),
        ("app:write".into(), "항목 만들기와 고치기".into()),
    ],
    roles: vec![
        ("member".into(), vec!["app:read".into(), "app:write".into()]),
        ("viewer".into(), vec!["app:read".into()]),
    ],
    trusted_proxy: true,                            // 앞단이 X-Forwarded-For 를 붙일 때만
    ..Default::default()                            // 토큰·세션 수명은 기본값
})?;

let api = Router::new().route("/mcp", get(api));    // tower 서비스면 route_service 로 넣는다
let pages = Router::new()
    .route("/hello", get(hello).post(hello_post))
    .with_state(gate.clone());
let public = gate.host_guard(
    Router::new()
        .merge(gate.router())                       // /.well-known/*, /oauth/*, /login, /account
        .route("/mcp", any_service(gate.protect(api))) // bearer 검사, 401 + WWW-Authenticate
        .merge(pages),                              // 앱의 페이지: Session 추출기와 CSRF
);

let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
axum::serve(listener, public.into_make_service_with_connect_info::<SocketAddr>()).await?;
```

`protect` 는 `Router::layer` 라서 그 라우터의 폴백에도 걸린다. `merge` 로 합치면 앱의 없는 경로가 모두
404 대신 401 이 되므로, 지킨 라우터는 위처럼 경로 하나의 서비스(`any_service`)로 올린다. 경로는 그대로 넘어가므로
안쪽 라우터도 같은 경로(`/mcp`)를 쓴다. `host_guard` 는 모든 경로를 합친 뒤 마지막에 씌운다.

`into_make_service_with_connect_info::<SocketAddr>()` 로 띄워야 접속 주소별 한도가 주소를 안다.
그러지 않으면 모든 요청이 한 주소(`unknown`)로 세어진다. 앞단 프록시 뒤라면 `trusted_proxy: true`
로 `X-Forwarded-For` 의 마지막 값(헤더가 여럿이면 마지막 헤더의 마지막 값)을 쓴다. 프록시가 그 헤더를
덮어쓰지 않는다면 켜지 않는다. 주소별 한도는 IPv6 를 /64 하나로 묶어 세고, IPv4 를 담은 IPv6 주소는 그 IPv4
로 센다(`limit_key`).

`public_url` 은 `https://` 여야 한다. 시험용으로 `http://127.0.0.1:포트`, `http://localhost:포트`
만 받는다. 이때는 쿠키 이름이 `authgate_session` 이 되고 `Secure` 가 빠진다. `validate` 는 호스트를
소문자로, 스킴의 기본 포트를 떼어 정규화하고(빈 호스트, 숫자가 아닌 포트는 거절), `host_guard` 는 요청의
`Host` 도 같은 꼴로 바꿔 비교한다(`Host: h:443` 은 `https://h` 와 같다).

### bearer 로 보호한 경로

`Gate::protect` 를 지난 요청에는 `Identity` 가 실려 있다. 스코프는 토큰의 스코프 중 계정의 지금
역할이 허용하는 것이다. 검사는 앱이 한다.

```rust
async fn api(Extension(who): Extension<Identity>) -> Result<String, StatusCode> {
    if !who.has("app:read") {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(format!("{} ({})", who.name, who.client_id))
}
```

### 앱의 페이지

`Session` 은 로그인을 마친 브라우저 세션의 추출기다. 세션이 없거나 로그인 절차(비밀번호 변경,
TOTP 등록)가 남았거나 계정이 비활성이면 `/login?next=<지금 경로와 쿼리>` 로 303 을 보내고, 로그인을
마치면 그 경로로 돌아온다. bearer 토큰으로는 `Session` 이 만들어지지 않는다.

상태를 바꾸는 폼에는 `session.csrf` 를 `name="csrf"` 숨은 칸으로 넣고, 받을 때
`session.check_csrf(...)` 로 확인한다. `check_csrf` 는 요청의 `Origin`(있으면)이 `public_url` 과
같은지도 본다. `Gate::page(title, body_html)` 은 authgate 의 페이지와 같은 틀과 보안 헤더
(`Content-Security-Policy: default-src 'none'; style-src 'self'; form-action 'self';
frame-ancestors 'none'; base-uri 'none'`, `X-Content-Type-Options: nosniff`,
`Referrer-Policy: same-origin`, `Cache-Control: no-store`)로 응답을 만든다. `title` 은 이스케이프하고
`body_html` 은 그대로 넣으므로, 넣는 값은 모두 `escape` 를 거친다. 스크립트와 인라인 스타일은
CSP 가 막는다. `Referrer-Policy` 를 `no-referrer` 로 두지 않는 것은, 그러면 브라우저가 같은 출처의 폼
POST 에도 `Origin: null` 을 붙여 `Origin` 검사에 모든 폼이 막히기 때문이다. 다른 출처로는 Referer 가 나가지 않는다.

```rust
async fn hello(State(gate): State<Gate>, session: Session) -> Response {
    let body = format!(
        r#"<p>{} 님</p>
<form method="post" action="/hello">
<input type="hidden" name="csrf" value="{}">
<button type="submit">누르기</button>
</form>"#,
        escape(&session.account.name),
        escape(&session.csrf),
    );
    gate.page("인사", &body)
}

#[derive(serde::Deserialize)]
struct HelloForm {
    csrf: String,
}

async fn hello_post(
    State(gate): State<Gate>,
    session: Session,
    Form(form): Form<HelloForm>,
) -> Response {
    if !session.check_csrf(&form.csrf) {
        return StatusCode::FORBIDDEN.into_response();
    }
    gate.page("완료", "<p>받았습니다.</p>")
}
```

앱의 상태가 `Gate` 가 아닌 자기 구조체라면 `impl FromRef<AppState> for Gate` 를 두면 `Session` 을
그대로 쓸 수 있다.

### 관리

`gate.admin()` 은 HTTP 가 아닌 함수다. 앱의 관리 화면에서 부른다.

- `add_account(id, name, email, role)` → 임시 비밀번호(돌려줄 뿐 어디에도 남기지 않는다)
- `reset_password(id)` → 임시 비밀번호. 그 계정의 토큰 묶음, 브라우저 세션, 쓰지 않은 인가 코드를 모두 지운다
- `reset_totp(id)`(세션과 쓰지 않은 인가 코드를 지운다), `set_disabled(id, bool)`(비활성이면 토큰 묶음,
  세션, 쓰지 않은 인가 코드를 지운다. 다시 켜도 예전 세션은 살아나지 않는다), `set_role(id, role)`, `accounts()`
- 비밀번호를 해시하는 관리 함수(`add_account`, `reset_password`)는 해시 자리(아래)를 기다릴 수 있으니
  비동기 앱에서는 블로킹 스레드(`spawn_blocking`)에서 부른다.
- `grants()`, `revoke_grant(grant_id)`: 연결(갱신할 수 있는 토큰 묶음) 목록과 폐기

`gate.audit(kind, account_id, detail)` 은 앱의 일을 authgate 의 감사 기록(`audit.jsonl`)에 한 줄 남긴다. 비밀값은 넣지 않는다.

## 경로

| 경로 | 내용 |
| --- | --- |
| `GET /.well-known/oauth-authorization-server` | RFC 8414 메타데이터 |
| `GET /.well-known/oauth-protected-resource`, `GET /.well-known/oauth-protected-resource<resource_path>` | RFC 9728 메타데이터 |
| `POST /oauth/register` | 동적 클라이언트 등록(JSON, 공개 클라이언트) |
| `POST /oauth/token` | `authorization_code`, `refresh_token` |
| `POST /oauth/revoke` | 토큰 폐기 |
| `GET /oauth/authorize` | 동의 화면. 로그인 전이면 `/login?next=...` 로 보낸다 |
| `POST /oauth/authorize` | 허용·거부. 이동 페이지로 클라이언트의 redirect 주소에 돌아간다 |
| `GET/POST /login` | 아이디와 비밀번호 |
| `GET/POST /login/totp` | TOTP 코드 |
| `GET/POST /account` | 내 계정. 비밀번호 변경, TOTP 등록(처음 설정) |
| `POST /logout` | 로그아웃(CSRF 필요) |
| `GET /authgate.css` | 페이지 스타일시트. `Config::stylesheet` 가 있으면 그 내용 |

## 로그인과 세션

- 비밀번호 → TOTP 코드. 새 계정이나 비밀번호를 재설정한 계정은 비밀번호를 바꾸고, TOTP 가 없으면
  등록해야 로그인이 끝난다. 그 전의 세션은 `/login/totp`, `/account`, `/logout` 에만 쓰인다.
- 계정당 연속 5번 실패하면 15분 잠긴다. 접속 주소당 로그인 시도(비밀번호, TOTP)는 분당 10번이다.
  실패 글은 아이디가 있는지 드러내지 않는다. 32바이트보다 긴 아이디는 실패 기록에 넣지 않는다.
- argon2 는 한 번에 약 19 MiB 를 쓴다. 비밀번호 해시와 확인은 프로세스 전체에서 동시에 `HASH_SLOTS`(4)개까지만
  돈다(`HashSlot`). 로그인 페이지는 자리를 `HASH_WAIT`(3초)까지만 블로킹 스레드 밖에서 기다리고, 넘으면 503
  쪽지로 끝낸다. 동기 호출(관리 함수)은 `BLOCKING_HASH_WAIT`(60초)까지 기다린다.
- 관리 함수의 잠금 순서는 계정 → 클라이언트 → 인가 코드 → 토큰 묶음이다. 세션 표는 다른 잠금을 쥔 채
  쥐지 않는 마지막 잠금이다. 코드를 토큰으로 바꿀 때는 토큰 묶음 잠금을 쥔 채 계정을 다시 읽어, 비활성이거나
  비밀번호 변경·TOTP 등록이 남은 계정이면 거절한다. TOTP 를 새로 등록하면 그 세션 말고 그 계정의 다른 세션을 지운다.
- 세션 쿠키 `__Host-authgate_session`: `Secure; HttpOnly; SameSite=Lax; Path=/`,
  `Max-Age` 는 `Config::session_ttl`(기본 8시간). 값은 256비트 난수이고 서버는 그 SHA-256 만
  메모리에 둔다. 로그인 단계가 바뀔 때마다 값을 새로 만든다. 요청마다 계정을 다시 읽어 비활성
  계정의 세션은 바로 끊는다.
- 로그인 폼만 본 방문자에게는 서버 상태를 두지 않는다. 대신 로그인 쿠키 `__Host-authgate_login`
  (같은 속성, `Max-Age=3600`)에 난수를 주고, 폼의 CSRF 토큰은 그 값을 `Gate` 를 열 때 만든 메모리
  키로 HMAC-SHA256 한 것이다. 토큰이 맞지 않으면(서버를 다시 시작해 키가 바뀐 경우 포함) 비밀번호를
  보지 않고 새 로그인 폼을 다시 그린다. 비밀번호를 맞히면 로그인 쿠키를 지우고, 그와 상관없는 새
  값으로 세션을 처음 만든다.
- 로그인 중 세션(TOTP, 처음 설정)은 10분 동안 살고 계정당 3개까지다. 넘으면 그 계정의 가장 오래된
  로그인 중 세션만 버리므로, 다른 사용자의 세션이나 로그인을 마친 세션은 버리지 않는다.
- `next` 는 `/` 하나로 시작하는 이 서버 안의 경로만 받는다(`//`, `/\`, 공백·제어 문자 거절).
  아니면 `/account` 로 간다.
- 인가 요청은 서버에 두지 않는다. 쿼리(`next`)와 동의 화면의 숨은 칸으로 들고 다니고 받을 때마다
  다시 확인한다. 서버가 다시 시작하면 세션은 사라지지만 로그인을 다시 하면 같은 요청으로 이어진다.
- 갱신 토큰의 수명(`Config::refresh_ttl`, 기본 30일)은 처음 로그인한 때부터 센다. 갱신해도 늘지 않는다.
- 감사 기록에는 접속 주소와 함께 `login_succeeded`(TOTP 까지 마쳐 로그인한 때), `login_failed`(`detail` 은
  `password`, `totp`, `disabled`, `unknown_account` 중 하나), `login_locked`(잠금이 시작될 때 한 번),
  `consent_granted`·`consent_denied`(계정 id, 클라이언트 id)를 남긴다. 받은 비밀번호와 코드는 적지 않고,
  없는 아이디면 받은 글을 계정 id 로 적지 않는다. 잠긴 동안의 거절과 접속 주소 한도로 막힌 시도는 적지 않는다.

## 저장

`Gate::open` 은 `data_dir` 에 다음 파일을 둔다.

| 파일 | 내용 |
| --- | --- |
| `accounts.json` | 계정. 비밀번호는 argon2id PHC 문자열, TOTP 비밀키는 base32 |
| `clients.json` | 등록한 OAuth 클라이언트 |
| `grants.json` | 토큰 묶음. 액세스·갱신 토큰은 SHA-256 해시로만 |
| `audit.jsonl` | 감사 기록(로그인 성공·실패, 잠금, 동의·거부, 클라이언트 등록, 코드·토큰 발급, 갱신, 폐기, 재사용 감지). 비밀번호·토큰·코드는 넣지 않는다 |

파일은 임시 파일에 쓴 뒤 이름을 바꿔 통째로 바꾼다. 세션, 인가 코드, 한도 카운터, 로그인 실패
횟수는 메모리에만 있다.

### 저장소 바꾸기

저장은 `authgate::store::Store` 트레이트 뒤에 있다. 목록을 통째로 읽고 쓰는 일곱 함수다
(`accounts`, `save_accounts`, `clients`, `save_clients`, `grants`, `save_grants`, `audit`).
DB 를 쓰려면 이것을 구현하고 `Gate::open_with` 로 연다.

```rust
let store: Arc<dyn authgate::store::Store> = Arc::new(MyDbStore::connect(url)?);
let gate = Gate::open_with(config, store, Arc::new(authgate::secret::SystemClock))?;
```

읽고-고치고-쓰는 동안의 잠금은 authgate 가 프로세스 안에서 쥔다. 한 저장소를 여러 프로세스가 함께
쓴다면 구현 쪽에서 쓰기를 직렬화해야 한다.

## 한계

- TOTP 비밀키는 `accounts.json` 에 평문(base32)으로 있다. 데이터 폴더의 권한을 좁혀 둔다.
- 세션, 인가 코드, 한도와 잠금 카운터는 메모리에 있다. 서버를 다시 시작하면 모두 로그아웃되고
  카운터가 처음부터 다시 센다. 여러 프로세스로 나눠 띄우면 각자 따로 센다.
- 공개 클라이언트만 받는다. 클라이언트 이름은 클라이언트가 스스로 적은 것이라 동의 화면에
  "확인되지 않은 이름" 으로 보인다. 등록은 주소당 시간당 20건, 전체 500건이다. 표가 차면 토큰을 한 번도
  받지 않은 가장 오래된 클라이언트를 지우고 받고, 모든 클라이언트가 토큰을 받은 적이 있을 때만 거절한다.
- 감사 기록을 쓰지 못하면 요청은 그대로 처리하고 표준 오류에 한 줄(종류와 이유)만 남긴다.
- 페이지 글은 한국어이고, 스타일시트만 `Config::stylesheet` 로 바꿀 수 있다.
- QR 그림은 만들지 않는다. TOTP 등록 화면은 비밀키와 `otpauth://` 주소를 글로 보여 준다.
