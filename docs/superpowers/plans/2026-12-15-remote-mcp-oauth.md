# 원격 MCP 서버와 OAuth 2.1 인증 서버 구현 계획

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 팀원이 밖에서 MCP 클라이언트에 서버 주소만 넣고 로그인해, 대화형 개발 지시와 SOP 실행을 하고 결과를 브랜치로 받아 가게 한다.

**Architecture:** 인증 서버는 NexusForge 를 모르는 새 크레이트 `authgate`(계정, OAuth 2.1, 로그인 페이지, bearer·세션 검사)로 만든다. `nexusforge` 서버는 포트를 하나 더 열어 `authgate` 의 라우터, `rmcp` 로 만든 `/mcp`, 승인·올리기 페이지만 올린다. 로컬 라우터와 `guard_local` 은 바꾸지 않는다.

**Tech Stack:** Rust(tokio, axum 0.8), `rmcp` 3.x(Streamable HTTP 서버), `argon2`, `sha2`, `hmac`+`sha1`(TOTP), `rand`, `base64`, `toml`, Next.js/TypeScript.

**Spec:** `docs/superpowers/specs/2026-12-15-remote-mcp-oauth-design.md` — 작업마다 적힌 절을 함께 읽는다. 값(수명, 한도, 헤더)은 스펙이 기준이다.

## Global Constraints

- `authgate` 는 `nexus-core`, `nexus-server`, `rmcp` 에 의존하지 않는다. 코드·문서·테스트에 NexusForge, SOP, run 같은 낱말을 쓰지 않는다.
- 공개 라우터에는 이 계획에 적힌 경로만 올린다. `/api/*` 와 Studio 정적 파일을 올리지 않는다. 로컬 라우터와 `guard_local` 을 바꾸지 않는다.
- 승인·커밋·push·삭제·되돌리기를 MCP 도구로 만들지 않는다. 승인·올리기 페이지와 그 POST 는 쿠키 세션과 CSRF 토큰만 받는다(bearer 로는 닿지 않는다).
- 원격 요청에서 경로(`repo_path`, `reference_path`)와 하네스 설정(`harness_toml`)을 받지 않는다.
- 비밀번호·토큰·인가 코드·세션 값을 평문으로 디스크, 이벤트, 감사 기록, 서버 출력에 남기지 않는다. 토큰과 코드는 SHA-256 해시로만 저장한다.
- push 는 `repo.rs` 의 `push_result` 하나로만, `nexus/<실행 id>` 브랜치만, `--force` 없이 한다. git 인자는 고정하고 셸을 거치지 않으며 훅을 끈다.
- 값: access 토큰 3600초, refresh 30일, 인가 코드 60초, 세션 8시간, 비밀번호 12자 이상, 로그인 연속 5번 실패 시 15분 잠금, 접속 주소당 로그인 분당 10번, 등록 접속 주소당 시간당 20건·전체 500건, 공개 라우터 본문 1MB, `wait_seconds` 기본 40·최대 50, `read_file`·`get_changes` 256KB, 이벤트 요약 200줄·64KB, `max_active_runs` 기본 3, 공개 포트 기본 4788.
- `EventBody`(Rust)와 `RunEventBody`(`studio/src/lib/types.ts`)를 같은 작업에서 함께 고친다.
- 화면 문구는 한국어. 서버가 그리는 페이지의 모든 값은 HTML 이스케이프한다.
- 이 PC 빌드: Bash 에서 `export RUSTUP_HOME='D:\rust\rustup' CARGO_HOME='D:\rust\cargo'` 를 앞에 붙인다(GNU 툴체인, 한글 없는 경로).
- 브랜치 `feature/remote-mcp` 에서 작업한다. 커밋 메시지는 한국어 한 줄 요약에 `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>` 를 붙인다. push 와 main 병합은 사용자가 요청할 때만 한다.
- 새 의존성은 작업에 적힌 것만 더한다. 버전은 더하는 시점의 최신 안정판으로 고정해 적는다.

## Review Focus

스펙이 말하지 않지만 실제로 만날 입력이다. 각 줄의 테스트는 괄호 안 작업에 들어 있다.

1. `public_url` 을 끝에 `/` 를 붙이거나 경로를 붙여(`https://h/forge/`) 적는다 → 서버 시작 때 무엇이 틀렸는지 알려 주고 원격 창구를 열지 않는다. 조용히 틀린 메타데이터를 내지 않는다. (Task 1)
2. 클라이언트가 토큰 엔드포인트에 JSON 본문을 보내거나 필수 칸을 빼먹는다 → 500 이 아니라 `400 invalid_request` 와 RFC 형식 본문. (Task 4)
3. 팀원이 TOTP 코드를 `123 456` 처럼 공백을 넣거나 앞뒤 공백과 함께 붙여 넣는다 → 받아들인다. (Task 2)
4. 로그인·동의 도중 서버가 다시 시작돼 세션과 진행 중이던 인가 요청이 사라진다 → 오류 화면이 아니라 로그인으로 돌아가고, 로그인하면 원래 인가 요청(쿼리에 실려 있음)이 이어진다. 디스크에 있는 access·refresh 토큰은 계속 유효하다. (Task 5)
5. `get_run` 이 기다리는 동안 PC 주인이 로컬에서 그 실행을 지운다 → 끝까지 매달리지 않고 "실행을 찾을 수 없다"로 돌아온다. (Task 10)
6. push 가 자격 증명이 없거나 원격이 거절해 실패한다 → 커밋은 남고, 페이지에 이유가 보이고, "다시 올리기"가 같은 커밋을 올린다. 자격 증명 입력을 기다리며 멈추지 않는다. (Task 7, Task 12)

---

## 파일 지도

| 파일 | 책임 |
| --- | --- |
| `crates/authgate/src/lib.rs` | `Config`, `Gate`, 공개 타입 재수출 |
| `crates/authgate/src/store.rs` | 레코드 타입, `Store` 트레이트, `FileStore` |
| `crates/authgate/src/secret.rs` | 무작위 값, SHA-256, 상수 시간 비교, `Clock` |
| `crates/authgate/src/accounts.rs` | 비밀번호, TOTP, 로그인 검증과 잠금, `Admin` |
| `crates/authgate/src/oauth.rs` | 등록, 인가 코드, 토큰, 회전, 폐기 (HTTP 모름) |
| `crates/authgate/src/http.rs` | well-known, `/oauth/register`·`token`·`revoke`, bearer 층, Host 검사, 한도 |
| `crates/authgate/src/pages.rs` | 세션, CSRF, 로그인·계정·동의 페이지, `Session` 추출기, 페이지 틀 |
| `crates/authgate/tests/flow.rs` | 작은 axum 앱에 붙인 전체 흐름 |
| `crates/authgate/README.md` | 다른 앱에 붙이는 법 |
| `crates/nexus-core/src/remote.rs` | `remote.toml` |
| `crates/nexus-core/src/model.rs`, `snapshot.rs`, `engine.rs`, `chat.rs`, `history.rs` | `Actor`, `requested_by`, `by`, `RepoPushed` |
| `crates/nexus-core/src/repo.rs` | 커밋 작성자, `push_result`, `compare_url` |
| `crates/nexus-server/src/remote/mod.rs` | 공개 라우터 조립, 원격 실행 찾기·권한 |
| `crates/nexus-server/src/remote/mcp.rs` | rmcp 서버와 도구 |
| `crates/nexus-server/src/remote/summary.rs` | 이벤트 → 사람이 읽는 줄 |
| `crates/nexus-server/src/remote/pages.rs` | `/approve/{id}`, `/publish/{id}` |
| `crates/nexus-server/src/remote_admin.rs` | 로컬 API `/api/remote/*` |
| `crates/nexus-server/tests/remote.rs` | 원격 통합 테스트 |
| `studio/src/components/RemoteAccess.tsx` | "원격 접속" 화면 |
| `scripts/verify-remote.mjs` | 실제 엔진·브라우저 검증 |

---

### Task 1: `authgate` 뼈대 — 설정, 저장소, 비밀값 도구

**Spec:** 5절(모듈 경계, 저장), 12절(공개 주소)

**Files:**
- Create: `crates/authgate/Cargo.toml`, `src/lib.rs`, `src/store.rs`, `src/secret.rs`
- Modify: `Cargo.toml`(workspace members 에 `crates/authgate`)

**Interfaces — Produces:**

```rust
// lib.rs
pub struct Config {
    pub app_name: String,
    pub public_url: String,            // 검증 뒤에는 끝에 '/' 없음
    pub resource_path: String,         // 예: "/mcp"
    pub data_dir: std::path::PathBuf,
    pub scopes: Vec<(String, String)>,         // (이름, 동의 화면 설명)
    pub roles: Vec<(String, Vec<String>)>,     // (역할, 가질 수 있는 스코프)
    pub trusted_proxy: bool,
    pub access_ttl: u64,   // 3600
    pub refresh_ttl: u64,  // 2_592_000
    pub session_ttl: u64,  // 28_800
    pub stylesheet: Option<String>,
}
impl Default for Config   // 수명만 채운다. 나머지는 빈 값
impl Config {
    pub fn validate(&mut self) -> anyhow::Result<()>;
    pub fn resource(&self) -> String;      // public_url + resource_path
    pub fn insecure(&self) -> bool;        // http:// 이고 호스트가 127.0.0.1 또는 localhost
}

// secret.rs
pub trait Clock: Send + Sync { fn now(&self) -> u64; }   // unix 초
pub struct SystemClock;
pub fn random_token() -> String;           // 256비트, base64url, 패딩 없음
pub fn sha256_hex(value: &str) -> String;
pub fn same(a: &str, b: &str) -> bool;     // 상수 시간

// store.rs — 모두 Serialize + Deserialize + Clone
pub struct Account { pub id: String, pub name: String, pub email: String, pub password_hash: String,
    pub totp_secret: Option<String>, pub totp_last_step: u64, pub role: String, pub disabled: bool,
    pub must_change_password: bool, pub created_at: u64, pub last_login_at: Option<u64> }
pub struct Client { pub client_id: String, pub client_name: String, pub redirect_uris: Vec<String>,
    pub created_at: u64, pub last_used_at: Option<u64> }
pub struct Grant { pub grant_id: String, pub family_id: String, pub account_id: String, pub client_id: String,
    pub scopes: Vec<String>, pub access_hash: String, pub access_expires: u64,
    pub refresh_hash: String, pub refresh_expires: u64, pub created_at: u64, pub last_used_at: u64 }
pub struct AuditEntry { pub at: u64, pub kind: String, pub account_id: Option<String>,
    pub client_id: Option<String>, pub addr: Option<String>, pub detail: Option<String> }
pub trait Store: Send + Sync {
    fn accounts(&self) -> anyhow::Result<Vec<Account>>;
    fn save_accounts(&self, all: &[Account]) -> anyhow::Result<()>;
    fn clients(&self) -> anyhow::Result<Vec<Client>>;
    fn save_clients(&self, all: &[Client]) -> anyhow::Result<()>;
    fn grants(&self) -> anyhow::Result<Vec<Grant>>;
    fn save_grants(&self, all: &[Grant]) -> anyhow::Result<()>;
    fn audit(&self, entry: &AuditEntry) -> anyhow::Result<()>;
}
pub struct FileStore;  impl FileStore { pub fn new(dir: &std::path::Path) -> anyhow::Result<Self>; }
```

- [ ] **Step 1: 실패하는 테스트를 쓴다** (`lib.rs`, `store.rs` 의 `#[cfg(test)]`)
  - `validate_normalizes_and_rejects_bad_public_urls`: `https://h.example/` → `https://h.example`; `https://h.example/forge`, `http://h.example`, `ftp://h`, 빈 값은 오류이고 메시지에 `public_url` 이 들어 있다. `http://127.0.0.1:4788` 은 통과하고 `insecure()` 가 참. `resource_path` 가 `/` 로 시작하지 않으면 오류. 역할이 `scopes` 에 없는 스코프를 가리키면 오류.
  - `file_store_round_trips_and_writes_atomically`: 저장 뒤 읽으면 같고, 폴더에 `.tmp` 파일이 남지 않는다. 파일이 없으면 빈 목록.
  - `audit_appends_one_json_line_per_entry`.
  - `random_tokens_are_long_and_distinct`: 길이 43, 두 번 부르면 다르다.
- [ ] **Step 2:** `cargo test -p authgate` → 컴파일 실패 확인.
- [ ] **Step 3: 구현.** `FileStore` 는 `accounts.json`, `clients.json`, `grants.json`, `audit.jsonl` 을 쓴다. 저장은 같은 폴더의 임시 파일에 쓴 뒤 `rename`. 의존성: `anyhow`, `serde`, `serde_json`, `sha2`, `rand`, `base64`, `subtle`(dev: `tempfile`).
- [ ] **Step 4:** `cargo test -p authgate` → 통과. `cargo clippy -p authgate --all-targets -- -D warnings` → 경고 없음.
- [ ] **Step 5: 커밋** — "authgate 크레이트의 설정과 저장소를 더한다"

---

### Task 2: 계정 — 비밀번호, TOTP, 잠금, 관리 함수

**Spec:** 6절 "로그인과 페이지"(로그인 절차, TOTP, 잠금, 비밀번호), 11절(팀원 추가·재설정)

**Files:**
- Create: `crates/authgate/src/accounts.rs`
- Modify: `crates/authgate/src/lib.rs`, `Cargo.toml`(`argon2`, `hmac`, `sha1`)

**Interfaces — Consumes:** Task 1 의 `Store`, `Clock`, `Account`, `random_token`.

**Interfaces — Produces:**

```rust
pub struct Accounts { /* Arc<dyn Store>, Arc<dyn Clock>, 잠금 상태(메모리) */ }
pub enum LoginStep { NeedTotp, NeedSetup, Done }   // NeedSetup: 비밀번호 변경이나 TOTP 등록이 남음
pub enum LoginError { Invalid, Locked { until: u64 }, Disabled }
#[derive(Clone, Serialize)]
pub struct AccountView { pub id: String, pub name: String, pub email: String, pub role: String,
    pub disabled: bool, pub has_totp: bool, pub last_login_at: Option<u64> }
impl Accounts {
    pub fn new(store: Arc<dyn Store>, clock: Arc<dyn Clock>) -> Self;
    pub fn check_password(&self, id: &str, password: &str) -> Result<LoginStep, LoginError>;
    pub fn check_totp(&self, id: &str, code: &str) -> Result<(), LoginError>;
    pub fn change_password(&self, id: &str, new_password: &str) -> anyhow::Result<()>;   // 12자 미만이면 오류
    pub fn begin_totp(&self, id: &str) -> anyhow::Result<TotpSetup>;                     // 아직 저장하지 않는다
    pub fn confirm_totp(&self, id: &str, secret: &str, code: &str) -> anyhow::Result<()>;
    pub fn get(&self, id: &str) -> Option<AccountView>;   // 비활성 계정은 None
}
pub struct TotpSetup { pub secret: String /* base32 */, pub uri: String /* otpauth://totp/... */ }
pub fn totp_code(secret_base32: &str, step: u64) -> anyhow::Result<String>;   // RFC 6238, SHA-1, 6자리

pub struct Admin { /* Accounts + grants 접근 */ }
impl Admin {
    pub fn add_account(&self, id: &str, name: &str, email: &str, role: &str) -> anyhow::Result<String>; // 임시 비밀번호
    pub fn reset_password(&self, id: &str) -> anyhow::Result<String>;
    pub fn reset_totp(&self, id: &str) -> anyhow::Result<()>;
    pub fn set_disabled(&self, id: &str, disabled: bool) -> anyhow::Result<()>;
    pub fn set_role(&self, id: &str, role: &str) -> anyhow::Result<()>;
    pub fn accounts(&self) -> anyhow::Result<Vec<AccountView>>;
}
```

규칙: 계정 id 는 `[a-z0-9._-]{2,32}`. 임시 비밀번호는 무작위 16자이고 `must_change_password = true`. `reset_password` 와 `set_disabled(true)` 는 그 계정의 grant 를 모두 지운다. 없는 id 로 `check_password` 를 불러도 argon2 검증을 한 번 수행한다(고정 더미 해시). 잠금은 계정 id 기준 메모리 카운터.

- [ ] **Step 1: 실패하는 테스트**
  - `totp_matches_rfc6238_vectors`: 비밀키 `GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ`(ASCII `12345678901234567890`), 시각 59 → 6자리 `287082`; 시각 1111111109 → `081804`.
  - `totp_accepts_neighbor_steps_and_spaces_and_rejects_replay`: 현재·앞·뒤 칸의 코드를 받고, `" 123 456 "` 꼴을 받고, 두 칸 떨어진 코드는 거절, 같은 코드를 두 번째에는 거절.
  - `first_login_requires_setup`: `add_account` 뒤 임시 비밀번호로 `check_password` → `NeedSetup`. `change_password` + `confirm_totp` 뒤에는 `NeedTotp`.
  - `five_failures_lock_for_fifteen_minutes`: 5번 틀리면 `Locked { until: now + 900 }`, 맞는 비밀번호도 거절. 900초 뒤 풀린다.
  - `unknown_and_wrong_look_the_same`: 없는 id 와 틀린 비밀번호가 같은 `Invalid`.
  - `short_passwords_are_refused`(11자), `bad_ids_and_unknown_roles_are_refused`, `duplicate_id_is_refused`.
  - `disabling_drops_grants_and_hides_the_account`.
- [ ] **Step 2:** `cargo test -p authgate accounts` → 실패 확인.
- [ ] **Step 3: 구현.** 테스트용 `Clock` 은 `AtomicU64` 를 감싼 `TestClock` 을 `secret.rs` 에 `#[cfg(any(test, feature = "test-util"))]` 로 둔다.
- [ ] **Step 4:** 테스트·clippy 통과.
- [ ] **Step 5: 커밋** — "authgate 에 계정과 TOTP 를 더한다"

---

### Task 3: OAuth 로직 — 등록, 인가 코드, 토큰

**Spec:** 6절 표와 "규칙"

**Files:**
- Create: `crates/authgate/src/oauth.rs`
- Modify: `crates/authgate/src/lib.rs`

**Interfaces — Consumes:** Task 1·2.

**Interfaces — Produces:**

```rust
pub struct OAuth { /* store, clock, config 사본, 인가 코드(메모리) */ }
#[derive(Debug)] pub struct OAuthError { pub code: &'static str, pub description: String }  // RFC 오류 이름
pub struct AuthRequest { pub client_id: String, pub redirect_uri: String, pub code_challenge: String,
    pub code_challenge_method: String, pub scope: Option<String>, pub state: Option<String>, pub resource: Option<String> }
pub struct Checked { pub client: Client, pub scopes: Vec<String> }       // 동의 화면에 보일 것
pub struct TokenSet { pub access_token: String, pub refresh_token: String, pub expires_in: u64, pub scope: String }
pub struct Verified { pub account_id: String, pub client_id: String, pub scopes: Vec<String>, pub grant_id: String }
#[derive(Clone, Serialize)]
pub struct GrantView { pub grant_id: String, pub account_id: String, pub client_name: String,
    pub scopes: Vec<String>, pub created_at: u64, pub last_used_at: u64 }
impl OAuth {
    pub fn register(&self, client_name: &str, redirect_uris: &[String], addr: &str) -> Result<Client, OAuthError>;
    pub fn check(&self, req: &AuthRequest, role: &str) -> Result<Checked, OAuthError>;
    pub fn issue_code(&self, req: &AuthRequest, account_id: &str, scopes: &[String]) -> String;
    pub fn exchange_code(&self, code: &str, client_id: &str, redirect_uri: &str, verifier: &str,
        resource: Option<&str>) -> Result<TokenSet, OAuthError>;
    pub fn refresh(&self, refresh_token: &str, client_id: &str) -> Result<TokenSet, OAuthError>;
    pub fn revoke(&self, token: &str);
    pub fn verify(&self, access_token: &str) -> Option<Verified>;      // 만료·폐기·비활성 계정이면 None
    pub fn grants(&self) -> Vec<GrantView>;
    pub fn revoke_grant(&self, grant_id: &str) -> bool;
}
pub fn redirect_uri_allowed(uri: &str) -> bool;
```

오류 이름: 모르는 클라이언트 `invalid_client`; redirect 불일치·PKCE 없음·`S256` 아님·`resource` 불일치 `invalid_request`(`resource` 는 `invalid_target`); 코드·refresh 문제 `invalid_grant`; 스코프가 설정에 없으면 `invalid_scope`.

- [ ] **Step 1: 실패하는 테스트**
  - `redirect_uris`: 허용 — `https://a.example/cb`, `http://127.0.0.1:5123/cb`, `http://localhost/cb`, `cursor://auth/cb`. 거절 — `http://a.example/cb`, `javascript:alert(1)`, `data:text/html,x`, `file:///c:/x`, `https://a.example/cb#frag`, 빈 값.
  - `happy_path`: 등록 → `check` → `issue_code` → `exchange_code`(verifier `dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk`, challenge `E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM`) → `verify` 가 계정과 스코프를 준다. `expires_in == 3600`.
  - `pkce_is_required_and_checked`: challenge 없음, method `plain`, 틀린 verifier 모두 거절.
  - `code_is_single_use_and_expires`: 61초 뒤 거절. 두 번째 사용은 거절이고 첫 번째로 나간 토큰도 `verify` 가 None.
  - `redirect_and_resource_must_match`: 등록과 한 글자 다른 redirect, 다른 `resource`, 다른 클라이언트의 코드 모두 거절. `resource` 가 없으면 통과.
  - `refresh_rotates_and_reuse_revokes_the_family`: 회전 뒤 옛 access 는 무효. 옛 refresh 를 다시 쓰면 새 토큰까지 무효.
  - `scopes_are_limited_by_role`: 요청 없으면 역할의 전부, 역할에 없는 스코프는 빠지고, 남는 것이 없으면 `invalid_scope`.
  - `expiry`: 3601초 뒤 access None, 30일 뒤 refresh 거절.
  - `registration_limits`: 같은 주소에서 21번째, 전체 501번째 등록이 거절된다. 30일 넘게 토큰을 받지 않은 클라이언트는 다음 등록 때 지워진다.
  - `tokens_are_stored_hashed`: `grants.json` 에 발급한 토큰 문자열이 없다.
- [ ] **Step 2:** 실패 확인. **Step 3:** 구현. **Step 4:** 테스트·clippy 통과.
- [ ] **Step 5: 커밋** — "authgate 에 OAuth 2.1 토큰 로직을 더한다"

---

### Task 4: HTTP — 메타데이터, 등록·토큰·폐기 엔드포인트, bearer 층, Host 검사

**Spec:** 6절 표, 7절(bearer 검사, Origin), 12절

**Files:**
- Create: `crates/authgate/src/http.rs`
- Modify: `crates/authgate/src/lib.rs`, `Cargo.toml`(`axum`, `tokio`, `tower`(dev))

**Interfaces — Produces:**

```rust
#[derive(Clone)] pub struct Gate(/* Arc<Inner> */);
impl Gate {
    pub fn open(config: Config) -> anyhow::Result<Gate>;                       // FileStore, SystemClock
    pub fn open_with(config: Config, store: Arc<dyn Store>, clock: Arc<dyn Clock>) -> anyhow::Result<Gate>;
    pub fn router(&self) -> axum::Router;          // 이 작업: well-known, /oauth/register, /oauth/token, /oauth/revoke
    pub fn protect(&self, inner: axum::Router) -> axum::Router;      // bearer 검사, Identity 를 extensions 에 넣는다
    pub fn host_guard(&self, inner: axum::Router) -> axum::Router;   // Host, Origin, 본문 1MB, 보안 헤더
    pub fn admin(&self) -> Admin;
    pub fn config(&self) -> &Config;
}
#[derive(Clone, Debug)]
pub struct Identity { pub account_id: String, pub name: String, pub email: String, pub role: String,
    pub client_id: String, pub scopes: Vec<String> }
impl Identity { pub fn has(&self, scope: &str) -> bool; }
pub fn client_addr(headers: &HeaderMap, socket: Option<SocketAddr>, trusted_proxy: bool) -> String;
```

스펙 5절 예제는 `protect`·`host_guard` 가 서비스·층을 돌려주는 모양이지만, 타입을 단순하게 하려고 `Router` 를 받아 `Router` 를 돌려준다. `Admin` 에 `grants()`, `revoke_grant()` 를 더해 `OAuth` 의 것을 내준다.

- [ ] **Step 1: 실패하는 테스트** (`http.rs` 안, `tower::ServiceExt::oneshot`)
  - `metadata`: `/.well-known/oauth-authorization-server` 의 `issuer`, `authorization_endpoint`, `token_endpoint`, `registration_endpoint`, `revocation_endpoint` 가 `public_url` 로 시작하고 `code_challenge_methods_supported == ["S256"]`. `/.well-known/oauth-protected-resource` 와 `.../oauth-protected-resource<resource_path>` 가 같은 본문이고 `resource` 가 `Config::resource()`.
  - `token_endpoint_speaks_rfc_errors`: JSON 본문, `grant_type` 없음, 모르는 `grant_type` → 400 과 `{"error": ...}`(`invalid_request` / `unsupported_grant_type`), `Cache-Control: no-store`. 500 이 나오지 않는다.
  - `register_returns_a_public_client`: 201, `client_id` 있음, `client_secret` 없음, `token_endpoint_auth_method == "none"`.
  - `protect_rejects_missing_and_bad_tokens`: 401 과 `WWW-Authenticate` 에 `resource_metadata="<public_url>/.well-known/oauth-protected-resource"`. 유효한 토큰이면 안쪽 핸들러가 `Extension<Identity>` 를 읽는다.
  - `host_guard`: 다른 `Host` 403. `Origin` 이 있고 `public_url` 과 다르면 403. 1MB 넘는 본문 413. 응답에 `X-Content-Type-Options: nosniff`.
  - `client_addr_trusts_forwarded_only_when_told`: `trusted_proxy=false` 면 `X-Forwarded-For` 를 무시하고 소켓 주소, true 면 마지막 값.
- [ ] **Step 2:** 실패 확인. **Step 3:** 구현. `/oauth/token` 은 `application/x-www-form-urlencoded` 만 받는다. 한도 카운터는 `client_addr` 기준. **Step 4:** 테스트·clippy 통과.
- [ ] **Step 5: 커밋** — "authgate 에 OAuth 엔드포인트와 bearer 검사를 더한다"

---

### Task 5: 페이지 — 세션, CSRF, 로그인·계정·동의, 전체 흐름 테스트, README

**Spec:** 6절 "로그인과 페이지", 5절(앱에 내주는 것)

**Files:**
- Create: `crates/authgate/src/pages.rs`, `crates/authgate/tests/flow.rs`, `crates/authgate/README.md`
- Modify: `crates/authgate/src/http.rs`(`router()` 에 페이지 경로를 더한다), `lib.rs`

**Interfaces — Produces:**

```rust
pub struct Session { pub account: AccountView, pub csrf: String }
// FromRequestParts<S> where Gate: FromRef<S>. 세션이 없거나 설정이 덜 끝났으면
// `/login?next=<지금 경로와 쿼리>` 로 보내는 303 을 거절값으로 돌려준다.
impl Session { pub fn check_csrf(&self, submitted: &str) -> bool; }
impl Gate {
    pub fn page(&self, title: &str, body_html: &str) -> axum::response::Response;   // 공통 틀 + CSP 헤더
}
pub fn escape(text: &str) -> String;     // HTML 이스케이프
```

경로: `GET/POST /login`, `GET/POST /login/totp`, `GET/POST /account`(비밀번호 변경, TOTP 등록), `POST /logout`, `GET /oauth/authorize`(동의 화면), `POST /oauth/authorize`(허용·거부), `GET /authgate.css`.

규칙: 쿠키 이름 `__Host-authgate_session`(`insecure()` 면 `authgate_session` 이고 `Secure` 없음), `HttpOnly; SameSite=Lax; Path=/; Max-Age=28800`. 세션 값은 메모리에 해시로 둔다. `next` 는 `/` 로 시작하고 `//` 로 시작하지 않는 것만 받는다. 동의 화면은 클라이언트 이름에 "확인되지 않은 이름" 표시를 붙이고 redirect 호스트와 스코프 설명을 보여 준다. 거부하면 `error=access_denied` 와 `state` 를 붙여 redirect 한다. `state` 는 그대로 돌려준다. 스크립트를 쓰지 않는다.

- [ ] **Step 1: 실패하는 테스트** (`tests/flow.rs`: `Gate` 를 붙인 작은 axum 앱. 보호된 `/api/whoami` 와 `Session` 을 쓰는 `/private`)
  - `full_flow`: 등록 → `/oauth/authorize` 가 `/login?next=...` 로 303 → 임시 비밀번호 로그인 → `/account` 에서 비밀번호 변경과 TOTP 등록 → `next` 로 돌아와 동의 → redirect 의 `code` 와 `state` → 토큰 → `/api/whoami` 가 계정 id 를 준다.
  - `restart_loses_sessions_but_keeps_tokens`: 같은 `data_dir` 로 `Gate` 를 새로 열면 옛 쿠키는 `/login?next=` 로 303(쿼리의 인가 요청이 `next` 에 그대로 있음), 옛 access·refresh 토큰은 유효.
  - `csrf_and_origin`: CSRF 칸 없는 `POST /oauth/authorize` 와 `POST /account` 는 403. bearer 토큰만 들고 `/private` 를 부르면 303(세션 아님).
  - `open_redirect_is_refused`: `next=https://evil.example`, `next=//evil.example` 는 `/account` 로 간다.
  - `pages_escape_and_carry_csp`: 클라이언트 이름 `<script>x</script>` 가 동의 화면에 `&lt;script&gt;` 로 나오고, 응답에 스펙 6절의 CSP 가 그대로 있다.
  - `login_is_throttled_per_address`: 같은 주소에서 분당 11번째 로그인 시도는 429.
  - `disabled_account_loses_session_and_tokens`.
- [ ] **Step 2:** 실패 확인. **Step 3:** 구현. 페이지 글은 한국어. **Step 4:** `cargo test -p authgate`, clippy 통과.
- [ ] **Step 5: README 를 쓴다.** 붙이는 법(스펙 5절 예제를 Task 4 의 실제 모양으로), 경로 목록, 저장 파일, `Store` 를 바꾸는 법, 한계(TOTP 비밀키 평문, 한도가 메모리). NexusForge 를 언급하지 않는다.
- [ ] **Step 6:** `grep -rniE "nexus|sop" crates/authgate` → 결과 없음.
- [ ] **Step 7: 커밋** — "authgate 에 로그인·동의 페이지와 전체 흐름 테스트를 더한다"

---

### Task 6: `remote.toml` 과 기록 — `Actor`, `requested_by`, `by`

**Spec:** 5절(설정 파일), 10절(기록)

**Files:**
- Create: `crates/nexus-core/src/remote.rs`
- Modify: `crates/nexus-core/src/lib.rs`, `model.rs`, `snapshot.rs`, `engine.rs`, `chat.rs`, `history.rs`, `studio/src/lib/types.ts`, `studio/src/lib/runState.ts`(새 칸을 읽기만), 이벤트를 만드는 호출부

**Interfaces — Produces:**

```rust
// remote.rs
pub struct RemoteConfig { pub enabled: bool, pub public_url: String, pub port: u16 /* 4788 */,
    pub bind: String /* "127.0.0.1" */, pub trusted_proxy: bool, pub max_active_runs: usize /* 3 */,
    pub projects: Vec<Project> }
pub struct Project { pub id: String, pub name: String, pub repo_path: PathBuf,
    pub preset: Option<String>, pub push_remote: Option<String> }
pub fn load(root: &Path) -> anyhow::Result<Option<RemoteConfig>>;      // 파일이 없으면 None
pub fn projects(root: &Path) -> anyhow::Result<Vec<Project>>;          // 요청마다 다시 읽는다
impl Project { pub fn harness(&self, root: &Path) -> anyhow::Result<HarnessConfig>; }  // preset 또는 루트 harness.toml

// model.rs
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Actor { pub account_id: String, pub name: String }
// EventBody: RunStarted.requested_by, ApprovalResolved.by, ChatUser.by, RunResumed.by, RepoCommitted.by
//   모두 Option<Actor>, #[serde(default, skip_serializing_if = "Option::is_none")]

// snapshot.rs — RunSnapshot 에 (RunSettings 가 아니라) 더한다. 해시에 들어가지 않는다.
pub requested_by: Option<Actor>,     // #[serde(default, skip_serializing_if = "Option::is_none")]
impl RunSnapshot { pub fn with_requester(self, actor: Option<Actor>) -> Self; }

// engine.rs / chat.rs
impl Run { pub fn resolve_approval_by(&self, step_id: &str, approved: bool, reason: Option<String>, by: Option<Actor>) -> bool; }
// resolve_approval_with 는 by = None 으로 위를 부른다.
// ChatSession 의 지시 받는 함수와 Engine::resume 에도 by: Option<Actor> 를 받는 길을 같은 방식으로 더한다.
// history 요약 항목에 requested_by: Option<Actor>
```

규칙: 프로젝트 id 는 `[a-z0-9-]{1,40}` 이고 겹치면 오류. `repo_path` 는 절대 경로. `preset` 은 `templates/harness/<id>.toml` 이 있어야 한다. `push_remote` 는 `[A-Za-z0-9._-]+`. 이벤트를 만드는 기존 호출부는 모두 `None` 을 넘긴다.

- [ ] **Step 1: 실패하는 테스트**
  - `remote.rs`: `parses_defaults_and_projects`(스펙 5절 예제), `missing_file_is_none`, `rejects_duplicate_ids_relative_paths_unknown_presets_and_bad_remote_names`(메시지에 프로젝트 id 가 들어 있다), `project_harness_falls_back_to_the_root_file`.
  - `snapshot.rs`: `requester_does_not_change_the_hash_and_survives_a_reload`; 기존 `saved_snapshot_loads_with_the_same_settings_and_hash` 가 그대로 통과.
  - `model.rs`: `events_without_actors_serialize_as_before`(`by` 가 없으면 JSON 에 `by` 키가 없다), `actor_round_trips_in_camel_case`(`accountId`).
  - `crates/nexus-core/tests/`(기존 SOP 테스트 파일): `approval_records_who_resolved_it`.
- [ ] **Step 2:** 실패 확인. **Step 3:** 구현. `types.ts` 에 `Actor` 와 다섯 이벤트의 선택 칸을 더한다. **Step 4:** `cargo test --workspace`, clippy, `cd studio && npx tsc --noEmit` 통과.
- [ ] **Step 5: 커밋** — "원격 설정 파일과 요청자 기록을 더한다"

---

### Task 7: 결과 브랜치 올리기 — 커밋 작성자, `push_result`, `compare_url`

**Spec:** 9절

**Files:**
- Modify: `crates/nexus-core/src/repo.rs`, `model.rs`(`RepoPushed`), `studio/src/lib/types.ts`, `studio/src/components/Timeline.tsx`(새 이벤트 한 줄), `crates/nexus-core/tests/repo.rs`

**Interfaces — Produces:**

```rust
pub struct Author { pub name: String, pub email: String }
impl RepoLink {
    pub fn commit_as(&self, workspace: &Path, message: &str, expected_tree: &str,
        secrets_reviewed: bool, author: Option<&Author>) -> Result<Committed>;
    // commit() 은 author = None 으로 위를 부른다.
    pub fn push_result(&self, remote: &str) -> Result<Pushed>;
    pub fn unpushed(&self, remote: &str) -> Result<bool>;   // 결과 브랜치에 remote 에 없는 커밋이 있는지
}
pub struct Pushed { pub remote: String, pub branch: String, pub commit: String, pub compare_url: Option<String> }
pub fn compare_url(remote_url: &str, base_branch: &str, branch: &str) -> Option<String>;
// EventBody::RepoPushed { remote: String, branch: String, commit: String, by: Option<Actor> }  — "repo.pushed"
```

규칙: `author` 가 있으면 `--author=이름 <이메일>` 인자 하나로 넘긴다. 이름·이메일에 `<`, `>`, 줄바꿈이 있으면 오류. `push_result` 는 원본 저장소에서 `git push <remote> refs/heads/nexus/<id>:refs/heads/nexus/<id>` 를 실행한다. refspec 은 `RepoLink` 의 `branch` 로 만들고 `nexus/` 로 시작하지 않으면 오류. 환경 변수 `GIT_TERMINAL_PROMPT=0`, 훅 끔(기존 `git()` 도우미와 같은 설정), 60초 시간 제한. `compare_url` 은 `https://host/owner/repo(.git)`, `git@host:owner/repo(.git)`, `ssh://git@host/owner/repo` 를 `https://host/owner/repo/compare/<base>...<branch>` 로 바꾸고, 호스트가 `github.com` 이거나 `gitlab` 을 포함할 때만 Some. 주소의 `user:password@` 는 버린다. `base_branch` 가 없으면 None.

- [ ] **Step 1: 실패하는 테스트** (`tests/repo.rs`, 임시 bare 저장소를 `origin` 으로)
  - `commit_as_sets_the_author`: `git log -1 --format=%an <%ae>` 가 넘긴 값.
  - `author_with_angle_brackets_is_refused`.
  - `push_sends_only_the_result_branch`: bare 저장소의 브랜치가 원래 있던 것 + `nexus/<id>` 하나. 원본 저장소의 현재 브랜치와 HEAD 는 그대로.
  - `push_again_after_more_commits_fast_forwards`, `unpushed_tracks_the_remote`.
  - `push_to_a_missing_remote_fails_fast_and_keeps_the_commit`: 없는 remote 이름, 그리고 닿지 않는 `https://127.0.0.1:1/x.git` remote → 60초 안에 오류, 결과 브랜치의 커밋은 그대로.
  - `compare_urls`: 위 세 주소 형식과 `https://user:tok@github.com/o/r.git`(결과에 `tok` 없음), `https://example.com/o/r.git` → None.
- [ ] **Step 2:** 실패 확인. **Step 3:** 구현. **Step 4:** `cargo test -p nexus-core --test repo`, clippy, tsc 통과.
- [ ] **Step 5: 커밋** — "결과 브랜치를 원격 저장소로 올리는 경로를 더한다"

---

### Task 8: 공개 라우터와 두 번째 포트

**Spec:** 5절(구조), 12절

**Files:**
- Create: `crates/nexus-server/src/remote/mod.rs`, `crates/nexus-server/tests/remote.rs`
- Modify: `crates/nexus-server/src/lib.rs`(`AppState` 에 `remote: Option<Remote>`, `build`), `main.rs`, `control.rs`, `Cargo.toml`(`authgate`)

**Interfaces — Produces:**

```rust
// remote/mod.rs
pub struct Remote { pub gate: authgate::Gate, pub config: RemoteConfig }
pub(crate) fn open(cfg: &AppConfig) -> anyhow::Result<Option<Remote>>;     // remote.toml 이 없거나 꺼져 있으면 None
pub(crate) fn router(state: Shared) -> axum::Router;                       // gate.host_guard(gate.router() + 이후 작업의 경로)
pub(crate) fn actor(identity: &authgate::Identity) -> nexus_core::model::Actor;
pub(crate) fn remote_run(state: &Shared, id: &str) -> Result<(Arc<Run>, Actor), RemoteError>;
// requested_by 가 있는 실행만 찾는다. 로컬 실행은 NotFound.
pub enum RemoteError { NotFound, Forbidden(String), Conflict(String), Invalid(String) }

// lib.rs
pub struct Built { pub local: Router, pub public: Option<(Router, std::net::SocketAddr)>, pub control: Control }
pub fn build_all(cfg: AppConfig, notifier: Option<Notifier>) -> anyhow::Result<Built>;
// build() 와 router() 는 그대로 두고 build_all 의 local 을 돌려준다(데스크톱 앱과 기존 테스트).
```

`authgate::Config`: `app_name "NexusForge"`, `resource_path "/mcp"`, `data_dir = <NEXUS_DATA>/remote`, 스코프 `nexus:read`("목록과 결과 읽기")·`nexus:run`("실행 시작과 지시"), 역할 `member`(둘 다)·`viewer`(`nexus:read`). `main.rs` 는 `public` 이 있으면 두 번째 리스너를 열고 `원격 접속: <public_url>/mcp` 를 출력한다. `remote.toml` 이 틀렸으면 이유를 출력하고 로컬만 띄운다(프로세스를 죽이지 않는다). `Control::shutdown` 이 공개 리스너도 닫는다.

- [ ] **Step 1: 실패하는 테스트** (`tests/remote.rs`; 도우미 `remote_app()` 이 임시 루트에 `remote.toml`(`public_url = "http://127.0.0.1:4788"`)을 쓰고 `build_all` 을 부른다)
  - `public_router_exposes_only_the_remote_surface`: 공개 라우터에서 `/api/bootstrap`, `/api/runs`, `/`, `/index.html` 이 404. `/.well-known/oauth-authorization-server` 는 200.
  - `local_router_is_unchanged`: 로컬 라우터에서 `/api/bootstrap` 200, `/.well-known/oauth-authorization-server` 는 Studio 폴백(OAuth 메타데이터가 아님).
  - `remote_is_off_without_the_file_or_when_disabled`: `public` 이 None.
  - `a_bad_remote_toml_keeps_the_local_server`: `public_url = "https://h/x/"` → `build_all` 이 `public` None 과 함께 성공하고 오류 글을 돌려주는 길이 있다(`Built` 에 `remote_error: Option<String>`).
  - `wrong_host_is_refused`.
- [ ] **Step 2:** 실패 확인. **Step 3:** 구현. **Step 4:** `cargo test -p nexus-server`, clippy 통과(기존 `api.rs`, `workflow.rs` 포함).
- [ ] **Step 5: 커밋** — "원격 접속용 공개 라우터와 포트를 더한다"

---

### Task 9: MCP 서버와 읽기 도구

**Spec:** 7절(엔드포인트, 도구 표의 read 줄, 볼 수 있는 실행, 파일 읽기, 이벤트 요약)

**Files:**
- Create: `crates/nexus-server/src/remote/mcp.rs`, `remote/summary.rs`
- Modify: `remote/mod.rs`, `Cargo.toml`(`rmcp`, `schemars`), `tests/remote.rs`

**Interfaces — Produces:**

```rust
// mcp.rs
pub(crate) fn service(state: Shared) -> axum::Router;   // "/mcp" 에 올릴 rmcp Streamable HTTP 서비스. mod.rs 가 gate.protect 로 감싼다
pub(crate) const TOOLS: [&str; 12] = ["list_sops", "list_engines", "list_projects", "start_sop", "start_chat",
    "send_message", "get_run", "list_runs", "stop_run", "list_files", "read_file", "get_changes"];
// summary.rs
pub(crate) fn status(state: &Shared, run: &Run) -> &'static str;
// "running" | "waiting_approval" | "idle" | "completed" | "failed" | "stopped"
pub(crate) fn lines(events: &[RunEvent], after_seq: u64) -> (Vec<String>, u64 /* next_seq */);   // 최대 200줄·64KB
```

- [ ] **Step 1:** `rmcp` 문서에서 확인하고 이 작업의 맨 위 주석에 적는다: Streamable HTTP 서버의 기능 플래그와 타입, 도구 선언 매크로, 요청의 `http::Extensions`(여기서 `authgate::Identity`)를 도구에서 읽는 방법, 서버 `instructions` 넣는 법. 도구에서 extensions 를 읽을 수 없으면 `gate.protect` 뒤에 `Identity` 를 tokio task-local 로 옮기는 층을 `mod.rs` 에 둔다.
- [ ] **Step 2: 실패하는 테스트** (`tests/remote.rs`; 도우미 `mcp_call(app, token, method, params)` 는 `initialize` 뒤 JSON-RPC 를 `/mcp` 로 보낸다. `token_for(app, role)` 은 `Admin` 과 `OAuth` 흐름으로 토큰을 만든다)
  - `tool_list_is_exactly_the_documented_twelve`: `tools/list` 의 이름 집합 == `TOOLS`. `approve`, `commit`, `push`, `delete` 가 들어간 이름이 없다.
  - `mcp_requires_a_token`: 토큰 없이 401 과 `WWW-Authenticate`.
  - `list_projects_hides_paths`: 결과 글에 `repo_path` 값이 없다.
  - `local_runs_are_invisible`: 로컬 API 로 시작한 실행이 `list_runs` 에 없고 `get_run` 은 찾을 수 없다는 오류.
  - `read_file_respects_guardrails`: `../` 경로, 보호 경로(`.env`), 256KB 넘는 파일(잘렸다는 표시) 각각.
  - `summary_lines`(`summary.rs` 단위 테스트): 단계 시작·끝, 명령과 성공 여부, 가드레일 차단, 승인 요청이 각각 한 줄이고, `after_seq` 뒤만 나오며, 300개 이벤트는 200줄에서 끊기고 `next_seq` 가 끊긴 자리다.
  - `instructions_warn_about_untrusted_content_and_approvals`: `initialize` 결과의 안내문에 "자료"와 `approval_url` 이 있다.
- [ ] **Step 3:** 실패 확인. **Step 4:** 구현(`list_sops`, `list_engines`, `list_projects`, `list_runs`, `get_run`(기다리기 없이), `list_files`, `read_file`, `get_changes`; 나머지 네 개는 "아직 없음" 오류를 내는 자리만). `read_file` 은 `guardrails::resolve` 와 그 실행 하네스의 `blocked_paths` 를 쓴다. **Step 5:** 테스트·clippy 통과.
- [ ] **Step 6: 커밋** — "원격 MCP 서버와 읽기 도구를 더한다"

---

### Task 10: 실행 도구 — 시작, 지시, 기다리기, 중지

**Spec:** 7절(run 줄, 경로를 받지 않는다, 하네스 설정, 시뮬레이션, 기다리기, 한도)

**Files:**
- Modify: `crates/nexus-server/src/lib.rs`(핸들러에서 공용 함수 뽑기), `remote/mcp.rs`, `remote/mod.rs`, `tests/remote.rs`

**Interfaces — Produces:**

```rust
// lib.rs — HTTP 형식과 무관한 시작 함수. 로컬 핸들러 start_run/start_chat 도 이것을 부른다.
pub(crate) struct SopStart { pub sop_id: String, pub goal: String, pub harness: Option<HarnessConfig>,
    pub harness_name: String, pub engine: Option<String>, pub model: Option<String>,
    pub repo_path: Option<PathBuf>, pub reference_path: Option<String>, pub skip_steps: Vec<String>,
    pub attachments: Vec<Upload>, pub requested_by: Option<Actor> }
pub(crate) async fn begin_sop(state: &Shared, start: SopStart) -> Result<Arc<Run>, ApiError>;
pub(crate) struct ChatStart { /* engine, model, harness, harness_name, repo_path, brief, reference_path, requested_by */ }
pub(crate) async fn begin_chat(state: &Shared, start: ChatStart) -> Result<Arc<ChatSession>, ApiError>;
pub(crate) async fn post_message(state: &Shared, id: &str, text: String, attachments: Vec<Upload>, by: Option<Actor>) -> Result<(), ApiError>;
// remote/mod.rs
pub(crate) fn active_remote_runs(state: &Shared) -> usize;        // requested_by 가 있고 run_busy 인 것
pub(crate) async fn wait_for_change(state: &Shared, id: &str, after_seq: u64, seconds: u64) -> Result<(), RemoteError>;
```

규칙: 원격 `start_*` 는 `repo_path`·`reference_path`·`harness_toml` 입력 칸을 스키마에 두지 않는다. `project` 가 있으면 `Project::repo_path` 와 `Project::harness(root)` 를, 없으면 루트 `harness.toml` 을 쓴다. 응답: `{ run_id, status, simulated?, next_seq, lines, approval_url?, publish_url? }`. `approval_url` 은 상태가 `waiting_approval` 일 때만. `stop_run`·`send_message` 는 `requested_by.account_id` 가 호출자와 같아야 한다. `wait_for_change` 는 이벤트가 더 생기거나 상태가 `running` 이 아니게 되면 돌아오고, 실행이 지워지면 `NotFound` 로 돌아온다.

- [ ] **Step 1: 실패하는 테스트**
  - `remote_sop_runs_simulated_to_the_approval_gate`: `start_sop`(엔진 없음) → `simulated: true` 와 "시뮬레이션 에이전트" 줄 → `get_run(wait_seconds)` 를 되풀이해 `waiting_approval` 과 `approval_url == "<public_url>/approve/<id>"`. 이벤트의 `run.started.requestedBy.accountId` 가 호출자.
  - `paths_and_harness_cannot_be_supplied`: 인자에 `repo_path`, `harness_toml`, `reference_path` 를 넣어 보내도 실행의 스냅샷 하네스가 루트 `harness.toml` 과 같고 저장소가 연결되지 않는다. 없는 `project` 는 오류이고 실행이 생기지 않는다.
  - `project_uses_its_repo_and_preset`: `preset = "node"` 프로젝트로 시작한 실행의 스냅샷 하네스가 그 프리셋이고 `nexus/<id>` 브랜치가 원본 저장소에 있다.
  - `viewer_cannot_start_or_stop`: `nexus:run` 없는 토큰으로 `start_sop`, `stop_run` 이 거절되고 이유에 스코프 이름이 있다.
  - `only_the_starter_can_stop_or_message`.
  - `max_active_runs_refuses_the_fourth`: 진행 중 3개에서 `start_sop` 과 `send_message` 가 거절되고 이유에 상한이 적혀 있다. 지시를 기다리는 대화는 세지 않는다.
  - `wait_seconds_is_clamped_and_returns_early`: 99 를 줘도 50초를 넘기지 않고(테스트는 tokio 시간 정지), 이벤트가 생기면 바로 돌아온다.
  - `waiting_ends_when_the_run_is_deleted`: 기다리는 중 로컬 API 로 실행을 지우면 "찾을 수 없다"로 돌아온다.
  - `too_long_goal_is_refused_like_the_local_api`.
  - `list_runs_shows_fresh_chats_and_everything_to_viewers`: 지시가 하나도 없는 원격 대화가 시작한 사람의 `list_runs` 에 나온다. `member` 는 기본으로 자기 것만, `all=true` 면 원격 전체. `viewer` 는 언제나 원격 전체.
  - 기존 `api.rs`, `workflow.rs` 가 그대로 통과(핸들러 리팩터링 회귀).
- [ ] **Step 2:** 실패 확인. **Step 3:** 구현. **Step 4:** `cargo test --workspace`, clippy 통과.
- [ ] **Step 5: 커밋** — "원격에서 SOP 와 대화를 시작하고 지시하는 도구를 더한다"

---

### Task 11: 승인 페이지

**Spec:** 8절

**Files:**
- Create: `crates/nexus-server/src/remote/pages.rs`
- Modify: `remote/mod.rs`, `tests/remote.rs`

**Interfaces — Consumes:** `authgate::Session`, `Gate::page`, `authgate::escape`; `review.rs` 의 검토 자료 함수; `Run::resolve_approval_by`; 로컬 `resume_run` 이 쓰는 재개 경로(`by` 포함).

**Interfaces — Produces:** 경로 `GET /approve/{id}`, `POST /approve/{id}`(칸: `csrf`, `step_id`, `decision` = `approve` | `reject`, `reason`), `POST /approve/{id}/rework`(칸: `csrf`).

규칙: 실행을 시작한 계정만(아니면 403 페이지). 사유 2,000자 한도(로컬과 같다). 디자인 미리보기는 원본 글을 `<pre>` 로만 보여 주고 "그린 화면은 이 PC 의 Studio 에서만 볼 수 있습니다"를 적는다. 승인 대기가 아니면 지금 상태를 보여 준다. 반려로 끝난 실행에는 "반려 사유를 반영해 다시 시키기" 버튼.

- [ ] **Step 1: 실패하는 테스트**
  - `approving_on_the_page_finishes_the_run`: Task 10 의 흐름을 승인 페이지 POST 로 이어 `completed`. `approval.resolved.by.accountId` 가 그 계정.
  - `bearer_tokens_cannot_approve`: `Authorization: Bearer` 만 붙인 `POST /approve/{id}` 는 로그인으로 303 이고 실행은 여전히 `waiting_approval`.
  - `csrf_is_required`, `another_member_cannot_approve`(403), `local_runs_have_no_page`(404).
  - `reject_then_rework_resumes`: 반려 → `failed` → `POST .../rework` → 다시 진행해 승인 대기. `run.resumed.by` 가 그 계정.
  - `design_previews_are_shown_as_escaped_source`: 미리보기 HTML 의 `<script>` 가 `&lt;script&gt;` 로 나오고 응답 CSP 는 `authgate` 의 것 그대로.
  - `goal_text_is_escaped`.
- [ ] **Step 2:** 실패 확인. **Step 3:** 구현. **Step 4:** 테스트·clippy 통과.
- [ ] **Step 5: 커밋** — "원격 승인 페이지를 더한다"

---

### Task 12: 올리기 페이지

**Spec:** 9절

**Files:**
- Modify: `crates/nexus-server/src/remote/pages.rs`, `remote/mcp.rs`(`get_changes` 의 `publish_url`, 올린 뒤 `branch`·`compare_url`), `tests/remote.rs`

**Interfaces — Consumes:** Task 7 의 `commit_as`, `push_result`, `unpushed`, `Author`, `EventBody::RepoPushed`; `authgate::Session`(`account.name`, `account.email`).

**Interfaces — Produces:** 경로 `GET /publish/{id}`, `POST /publish/{id}`(칸: `csrf`, `tree`, `message`, `secrets_reviewed`), `POST /publish/{id}/push`(칸: `csrf` — 다시 올리기).

규칙: 실행을 시작한 계정만. 프로젝트에 `push_remote` 가 없으면 페이지가 그 사실을 알리고 버튼이 없다. 에이전트가 일하는 중이면 409 페이지. 커밋은 됐는데 push 가 실패하면 커밋을 남기고 이유와 "다시 올리기" 버튼을 보여 준다. 실패한 push 는 `authgate` 감사 기록에 `kind: "push.failed"` 로 적는다(주소의 자격 증명은 뺀다). `git` 호출은 `spawn_blocking`.

- [ ] **Step 1: 실패하는 테스트** (임시 bare 저장소를 `origin` 으로 둔 프로젝트, 시뮬레이션 SOP 로 변경을 만든다)
  - `publish_commits_as_the_member_and_pushes_the_result_branch`: bare 저장소에 `nexus/<id>` 만 새로 생기고 작성자가 계정의 이름·이메일. 이벤트에 `repo.committed.by` 와 `repo.pushed`. 페이지와 `get_changes` 가 브랜치 이름을 준다.
  - `stale_tree_is_refused`, `secret_warning_needs_the_checkbox`(기존 커밋 테스트의 시크릿 픽스처 사용).
  - `project_without_push_remote_cannot_publish`, `another_member_cannot_publish`, `bearer_tokens_cannot_publish`.
  - `failed_push_keeps_the_commit_and_can_be_retried`: `origin` 을 없는 경로로 바꾼 뒤 올리기 → 페이지에 실패 이유와 "다시 올리기", 결과 브랜치에 커밋 있음 → `origin` 을 되돌리고 `POST .../push` → bare 저장소에 브랜치.
  - `publish_url_only_for_publishable_projects`.
- [ ] **Step 2:** 실패 확인. **Step 3:** 구현. **Step 4:** `cargo test --workspace`, clippy 통과.
- [ ] **Step 5: 커밋** — "원격에서 결과 브랜치를 올리는 페이지를 더한다"

---

### Task 13: 로컬 관리 API 와 Studio "원격 접속" 화면

**Spec:** 11절

**Files:**
- Create: `crates/nexus-server/src/remote_admin.rs`, `studio/src/components/RemoteAccess.tsx`
- Modify: `crates/nexus-server/src/lib.rs`(로컬 라우터에 경로, `bootstrap` 에 `remote` 요약), `tests/api.rs`, `studio/src/lib/api.ts`, `types.ts`, `Studio.tsx`(화면 진입점), `History.tsx`·실행 머리글("원격 · 이름" 표시), `globals.css`

**Interfaces — Produces (로컬 API, `guard_local` 아래):**

| 경로 | 본문 → 결과 |
| --- | --- |
| `GET /api/remote` | → `{ enabled, publicUrl, mcpUrl, error?, accounts: AccountView[], grants: GrantView[], projects: [{ id, name, repoPath, preset, pushRemote }] }` |
| `POST /api/remote/accounts` | `{ id, name, email, role }` → `{ password }` |
| `POST /api/remote/accounts/{id}/password` | → `{ password }` |
| `POST /api/remote/accounts/{id}/totp` | → `{ ok }` |
| `POST /api/remote/accounts/{id}/disabled` | `{ disabled }` → `{ ok }` |
| `POST /api/remote/accounts/{id}/role` | `{ role }` → `{ ok }` |
| `POST /api/remote/grants/{id}/revoke` | → `{ ok }` |

원격이 꺼져 있으면 `GET /api/remote` 는 `enabled: false` 와 `remote.toml` 예시 글을 주고, 나머지는 409.

- [ ] **Step 1: 실패하는 테스트** (`tests/api.rs`)
  - `remote_admin_adds_resets_and_disables_members`: 추가 → 임시 비밀번호(16자)가 응답에 한 번, `GET /api/remote` 에는 비밀번호·해시·TOTP 비밀키가 없다 → 비활성화하면 그 계정의 연결이 목록에서 사라진다.
  - `remote_admin_is_local_only`: 다른 `Host` 로 부르면 403. 공개 라우터에는 `/api/remote` 가 없다(404).
  - `remote_admin_conflicts_when_remote_is_off`.
  - `history_marks_remote_runs`: `GET /api/runs` 의 원격 실행 항목에 `requestedBy.name`.
- [ ] **Step 2:** 실패 확인. **Step 3:** 서버 구현. **Step 4:** Studio 구현 — 스펙 11절의 글 스케치대로. 임시 비밀번호는 대화 상자에 한 번만 보여 주고 복사 버튼을 둔다. 비활성화·끊기·재설정은 확인을 거친다.
- [ ] **Step 5:** `cargo test --workspace`, clippy, `cd studio && npx tsc --noEmit && npm run build` 통과.
- [ ] **Step 6:** 서버를 `remote.toml`(시험용 `http://127.0.0.1:4788`)과 함께 띄워 화면에서 팀원 추가 → 임시 비밀번호 → 비활성화까지 눌러 본다. `node scripts/verify-studio.mjs` PASS.
- [ ] **Step 7: 커밋** — "Studio 에 원격 접속 관리 화면을 더한다"

---

### Task 14: 문서, 검증 스크립트, 전체 검증

**Spec:** 13절, 14절

**Files:**
- Create: `scripts/verify-remote.mjs`, `remote.toml.example`
- Modify: `AGENTS.md`, `README.md`, `docs/PRD.md`(MCP 연동 줄)

- [ ] **Step 1: `scripts/verify-remote.mjs`** — 포트 4792(로컬)·4793(공개, `public_url = "http://127.0.0.1:4793"`)에 서버를 띄운다. `.nexus/browser-check` 에 `@modelcontextprotocol/sdk` 를 설치해 그 클라이언트로 OAuth(동적 등록, PKCE)를 거쳐 붙는다. 로그인·TOTP 등록·동의·승인·올리기 페이지는 Playwright 로 누른다(TOTP 코드는 스크립트가 계산). 확인: 도구 12개, 실제 `claude` 엔진으로 대화 지시 하나가 파일을 만들고 `read_file` 로 읽힌다, 시뮬레이션 SOP 를 승인 페이지로 끝까지, 임시 bare 저장소 프로젝트에서 올리기 뒤 브랜치와 작성자, `viewer` 토큰의 `start_sop` 거절, 브라우저 오류 없음. 끝에 `PASS: remote ...` 한 줄과 `.nexus/remote-verification.json`.
- [ ] **Step 2: AGENTS.md** — 구조 원칙에 스펙 13절의 네 규칙과 push 예외를 더한다. "하지 말 것"의 push 줄에 예외를 가리키는 말을 붙인다. 검증 절에 한 줄: 원격 접속(`authgate`, `remote/`, `remote.rs`, `push_result`, 원격 접속 화면)을 바꿨으면 `cargo test -p authgate`, `crates/nexus-server/tests/remote.rs`, `node scripts/verify-remote.mjs`.
- [ ] **Step 3: README** — "MCP 연동은 범위 밖" 줄을 고치고 "원격 접속" 절을 더한다: 켜는 법(`remote.toml`), 앞단 프록시 요구(HTTPS, `X-Forwarded-For`, `/mcp` 스트리밍 응답을 버퍼링하지 않기), 팀원 추가, 클라이언트에 주소 넣는 법, 도구 표, 승인·올리기 페이지, 한계(구독 계정 공유는 운영자 확인, TOTP 비밀키 평문, push 는 이 PC 의 git 자격 증명, 데스크톱 앱 제외, 실제 공개 주소의 클라이언트 확인은 사람이 함). 로컬 API 표에 `/api/remote/*`. 검증 기록에는 실제로 돌린 것만 적는다.
- [ ] **Step 4: 전체 검증**
  - `cargo test --workspace` → 실패 0. `cargo clippy --workspace --all-targets -- -D warnings` → 경고 없음.
  - `cd studio && npx tsc --noEmit && npm run build` → 통과.
  - `env -u CLAUDECODE node scripts/verify-remote.mjs` → PASS.
  - `env -u CLAUDECODE node scripts/verify-studio.mjs`, `verify-roadmap.mjs`, `verify-repo.mjs`, `verify-restart.mjs`, `node scripts/verify-brief.mjs` → PASS(핸들러 리팩터링, 이벤트·스냅샷·커밋 경로 변경의 회귀).
  - `grep -rniE "nexus|sop" crates/authgate` → 결과 없음.
- [ ] **Step 5: 커밋** — "원격 접속 문서와 검증 스크립트를 더한다"
- [ ] **Step 6: 사용자에게 넘길 것을 보고한다** — 실제 공개 HTTPS 주소에서 Claude 커스텀 커넥터와 Codex 로 붙여 보는 확인은 자동화하지 못했다는 것, 구독 약관 확인.
