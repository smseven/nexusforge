//! 브라우저 세션의 상태: 로그인 단계, CSRF 토큰, 쿠키.
//!
//! 서버에 두는 세션은 비밀번호를 맞힌 뒤부터만 생긴다. 로그인 폼을 보는 방문자에게는 서버 상태를
//! 두지 않고, 무작위 값의 로그인 쿠키와 그 값을 `Gate` 를 열 때 만든 메모리 키로 HMAC-SHA256 한
//! CSRF 토큰만 준다. 세션은 쿠키 값의 SHA-256 으로 찾고 계정별로도 묶어 두어, 한도를 넘었을 때
//! 그 계정 자신의 로그인 중 세션만 버린다. 로그인을 마친 세션은 버리지 않는다(TOTP 코드는 한 번만
//! 받으므로 계정당 30초에 하나보다 빨리 생기지 않는다). 로그인 단계가 바뀔 때마다 쿠키 값을 새로
//! 만든다. 계정은 요청마다 다시 읽어 비활성 계정의 세션은 바로 지운다.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use axum::http::header::{self, HeaderValue};
use axum::http::HeaderMap;
use axum::response::Response;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::accounts::{AccountView, TotpSetup};
use crate::http::{blocking, Gate};
use crate::secret::{random_token, sha256_hex};

/// 로그인 절차를 마치기 전 세션의 수명(초).
const PENDING_TTL: u64 = 600;
/// 계정 하나가 동시에 가질 수 있는 로그인 중 세션. 넘으면 그 계정의 가장 오래된 것을 버린다.
const MAX_PENDING_PER_ACCOUNT: usize = 3;
/// 로그인 쿠키(로그인 폼의 CSRF 용)의 수명(초).
const LOGIN_COOKIE_TTL: u64 = 3600;

/// 세션이 로그인 절차의 어디에 있는가.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// 비밀번호를 맞혔고 TOTP 코드가 남았다. `then_setup` 이면 그 뒤에 비밀번호 변경도 남았다.
    Totp { then_setup: bool },
    /// 비밀번호 변경이나 TOTP 등록이 남았다.
    Setup,
    /// 로그인을 마쳤다.
    Done,
}

#[derive(Clone)]
pub(crate) struct Entry {
    pub(crate) account_id: String,
    pub(crate) stage: Stage,
    pub(crate) csrf: String,
    expires: u64,
    /// 등록 중인 TOTP 비밀키. 코드를 확인하면 지운다.
    pub(crate) totp: Option<TotpSetup>,
}

impl Entry {
    pub(crate) fn new(gate: &Gate, account_id: &str, stage: Stage) -> Self {
        let ttl = gate.config().session_ttl;
        let ttl = if stage == Stage::Done { ttl } else { ttl.min(PENDING_TTL) };
        Self {
            account_id: account_id.to_string(),
            stage,
            csrf: random_token(),
            expires: gate.clock().now() + ttl,
            totp: None,
        }
    }
}

/// 쿠키 값의 SHA-256 → 세션, 그리고 계정 → 그 계정의 세션 키(만든 순서).
#[derive(Default)]
struct Table {
    entries: HashMap<String, Entry>,
    by_account: HashMap<String, Vec<String>>,
}

impl Table {
    fn remove(&mut self, key: &str) {
        let Some(entry) = self.entries.remove(key) else { return };
        if let Some(keys) = self.by_account.get_mut(&entry.account_id) {
            keys.retain(|k| k != key);
            if keys.is_empty() {
                self.by_account.remove(&entry.account_id);
            }
        }
    }
}

pub(crate) struct Sessions {
    table: Mutex<Table>,
    /// 로그인 폼 CSRF 토큰의 HMAC 키. 메모리에만 두고 서버를 다시 시작하면 바뀐다.
    login_key: [u8; 32],
}

impl Default for Sessions {
    fn default() -> Self {
        Self { table: Mutex::new(Table::default()), login_key: rand::random() }
    }
}

impl Sessions {
    fn lock(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn get(&self, value: &str, now: u64) -> Option<Entry> {
        let key = sha256_hex(value);
        let mut table = self.lock();
        let entry = table.entries.get(&key)?.clone();
        if entry.expires <= now {
            table.remove(&key);
            return None;
        }
        Some(entry)
    }

    /// 새 세션을 두고 쿠키 값을 돌려준다. `replacing` 의 세션은 지운다. 같은 계정의 만료된 세션을
    /// 버리고, 그 계정의 로그인 중 세션이 한도면 그 계정의 가장 오래된 것부터 버린다. 보는 것은
    /// 이 계정의 세션뿐이다.
    pub(crate) fn start(&self, replacing: Option<&str>, entry: Entry, now: u64) -> String {
        let mut table = self.lock();
        if let Some(old) = replacing {
            table.remove(&sha256_hex(old));
        }
        Self::insert(&mut table, entry, now)
    }

    /// 로그인 단계를 넘긴 세션 `old` 를 새 세션으로 바꾸고 새 쿠키 값을 돌려준다. `old` 가 이미 없으면(관리자가
    /// 계정을 멈추거나 재설정해 지웠으면) 아무것도 만들지 않고 `None` 이다. 확인과 바꾸기는 한 잠금 안에서 한다.
    pub(crate) fn replace(&self, old: &str, entry: Entry, now: u64) -> Option<String> {
        let mut table = self.lock();
        let old = sha256_hex(old);
        let live = table.entries.get(&old).is_some_and(|e| e.account_id == entry.account_id && e.expires > now);
        if !live {
            return None;
        }
        table.remove(&old);
        Some(Self::insert(&mut table, entry, now))
    }

    /// 세션 `value` 가 남아 있고 만료되지 않았으며 `account_id` 의 것인가. 계정 잠금이나 인가 코드 잠금을 쥔 채
    /// 부른다(세션 표는 마지막 잠금이다).
    pub(crate) fn holds(&self, value: &str, account_id: &str, now: u64) -> bool {
        self.lock().entries.get(&sha256_hex(value)).is_some_and(|e| e.account_id == account_id && e.expires > now)
    }

    fn insert(table: &mut Table, entry: Entry, now: u64) -> String {
        let value = random_token();
        let key = sha256_hex(&value);
        let account = entry.account_id.clone();
        let mut pending = Vec::new();
        for k in table.by_account.get(&account).cloned().unwrap_or_default() {
            match table.entries.get(&k) {
                Some(e) if e.expires <= now => table.remove(&k),
                Some(e) if e.stage != Stage::Done => pending.push(k),
                _ => {}
            }
        }
        if entry.stage != Stage::Done {
            let excess = (pending.len() + 1).saturating_sub(MAX_PENDING_PER_ACCOUNT);
            for k in pending.iter().take(excess) {
                table.remove(k);
            }
        }
        table.entries.insert(key.clone(), entry);
        table.by_account.entry(account).or_default().push(key);
        value
    }

    pub(crate) fn set_totp(&self, value: &str, totp: Option<TotpSetup>) {
        if let Some(entry) = self.lock().entries.get_mut(&sha256_hex(value)) {
            entry.totp = totp;
        }
    }

    pub(crate) fn remove(&self, value: &str) {
        self.lock().remove(&sha256_hex(value));
    }

    /// `account_id` 의 세션을 모두 지운다(관리자가 계정을 멈추거나 재설정했을 때).
    pub(crate) fn remove_account(&self, account_id: &str) {
        let mut table = self.lock();
        for k in table.by_account.get(account_id).cloned().unwrap_or_default() {
            table.remove(&k);
        }
    }

    /// 세션 `keep` 이 남아 있고 만료되지 않았으며 `account_id` 의 것이면, 그 계정의 다른 세션을 모두 지우고 참이다.
    /// 아니면 아무것도 지우지 않고 거짓이다. 확인과 지우기는 한 잠금 안에서 한다. 비밀번호 변경과 TOTP 등록이 계정
    /// 잠금을 쥔 채 저장 직전에 부른다(세션 표는 마지막 잠금이다): 그 뒤로 옛 비밀번호로 들어온 다른 세션은 남지 않는다.
    pub(crate) fn keep_only(&self, keep: &str, account_id: &str, now: u64) -> bool {
        let keep = sha256_hex(keep);
        let mut table = self.lock();
        let live = table.entries.get(&keep).is_some_and(|e| e.account_id == account_id && e.expires > now);
        if live {
            for k in table.by_account.get(account_id).cloned().unwrap_or_default() {
                if k != keep {
                    table.remove(&k);
                }
            }
        }
        live
    }

    /// 로그인 쿠키 값에 묶인 로그인 폼의 CSRF 토큰.
    pub(crate) fn login_csrf(&self, login_cookie: &str) -> String {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.login_key)
            .expect("HMAC 은 어떤 길이의 키도 받는다");
        mac.update(b"authgate login csrf\0");
        mac.update(login_cookie.as_bytes());
        URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.lock().entries.len()
    }
}

fn cookie_name(gate: &Gate, base: &str) -> String {
    if gate.config().insecure() {
        base.to_string()
    } else {
        format!("__Host-{base}")
    }
}

fn read_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| {
            let (key, value) = pair.trim().split_once('=')?;
            (key == name && !value.is_empty()).then(|| value.to_string())
        })
}

fn set_cookie(mut response: Response, gate: &Gate, name: &str, value: Option<&str>, ttl: u64) -> Response {
    let secure = if gate.config().insecure() { "" } else { "; Secure" };
    let (value, max_age) = match value {
        Some(value) => (value, ttl),
        None => ("", 0),
    };
    let cookie = format!(
        "{}={value}; Max-Age={max_age}; Path=/; HttpOnly; SameSite=Lax{secure}",
        cookie_name(gate, name)
    );
    if let Ok(cookie) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

/// 세션 쿠키를 심는다. `value` 가 `None` 이면 지운다.
pub(crate) fn with_cookie(response: Response, gate: &Gate, value: Option<&str>) -> Response {
    set_cookie(response, gate, "authgate_session", value, gate.config().session_ttl)
}

/// 로그인 쿠키를 심는다. `value` 가 `None` 이면 지운다.
pub(crate) fn with_login_cookie(response: Response, gate: &Gate, value: Option<&str>) -> Response {
    set_cookie(response, gate, "authgate_login", value, LOGIN_COOKIE_TTL)
}

/// 요청의 로그인 쿠키. [`random_token`] 모양(base64url 43자)이 아니면 없는 것으로 본다.
pub(crate) fn login_cookie(gate: &Gate, headers: &HeaderMap) -> Option<String> {
    let value = read_cookie(headers, &cookie_name(gate, "authgate_login"))?;
    let well_formed = value.len() == 43
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    well_formed.then_some(value)
}

/// 요청의 세션(쿠키 값, 세션). 단계는 가리지 않는다.
pub(crate) fn current(gate: &Gate, headers: &HeaderMap) -> Option<(String, Entry)> {
    let value = read_cookie(headers, &cookie_name(gate, "authgate_session"))?;
    let entry = gate.sessions().get(&value, gate.clock().now())?;
    Some((value, entry))
}

/// 로그인을 마친 세션과 그 계정.
pub(crate) struct Established {
    /// 세션 쿠키 값. 이 세션이 아직 남았는지 다시 볼 때 쓴다([`Sessions::holds`]).
    pub(crate) value: String,
    pub(crate) entry: Entry,
    pub(crate) account: AccountView,
}

/// 로그인을 마쳤고, 계정이 활성이며 비밀번호 변경·TOTP 등록이 남지 않은 세션. 계정이
/// 없어졌거나 비활성이면 세션을 지운다. 계정은 요청마다 다시 읽는다.
pub(crate) async fn established(gate: &Gate, headers: &HeaderMap) -> Option<Established> {
    let (value, entry) = current(gate, headers)?;
    if entry.stage != Stage::Done {
        return None;
    }
    let Some(account) = load_account(gate, &entry.account_id).await else {
        gate.sessions().remove(&value);
        return None;
    };
    if account.must_change_password || !account.has_totp {
        return None;
    }
    Some(Established { value, entry, account })
}

/// 계정 설정 화면에 쓸 수 있는 세션의 계정. 계정이 없어졌거나 비활성이면, 또는 로그인을 마친
/// 세션인데 관리자가 비밀번호나 TOTP 를 재설정했으면 세션을 지우고 `None`(다시 로그인).
pub(crate) async fn usable(gate: &Gate, value: &str, entry: &Entry) -> Option<AccountView> {
    let account = load_account(gate, &entry.account_id).await;
    let ok = account.as_ref().is_some_and(|a| {
        entry.stage == Stage::Setup || (!a.must_change_password && a.has_totp)
    });
    if !ok {
        gate.sessions().remove(value);
        return None;
    }
    account
}

/// 있고 활성인 계정.
pub(crate) async fn load_account(gate: &Gate, id: &str) -> Option<AccountView> {
    let accounts = gate.accounts().clone();
    let id = id.to_string();
    blocking(move || accounts.get(&id)).await.flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::TestClock;
    use crate::store::FileStore;
    use crate::Config;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use std::sync::Arc;

    fn gate(public_url: &str) -> (tempfile::TempDir, Gate) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(FileStore::new(dir.path()).unwrap());
        let config = Config {
            app_name: "Demo".into(),
            public_url: public_url.into(),
            resource_path: "/mcp".into(),
            ..Default::default()
        };
        let gate = Gate::open_with(config, store, Arc::new(TestClock::new(1))).unwrap();
        (dir, gate)
    }

    fn header_of(response: Response) -> String {
        response.headers()[header::SET_COOKIE].to_str().unwrap().to_string()
    }

    fn session_cookie(gate: &Gate, value: Option<&str>) -> String {
        header_of(with_cookie(StatusCode::OK.into_response(), gate, value))
    }

    #[test]
    fn session_cookie_attributes() {
        let (_dir, public) = gate("https://h.example");
        assert_eq!(
            session_cookie(&public, Some("v")),
            "__Host-authgate_session=v; Max-Age=28800; Path=/; HttpOnly; SameSite=Lax; Secure"
        );
        assert_eq!(
            session_cookie(&public, None),
            "__Host-authgate_session=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax; Secure"
        );
        assert_eq!(
            header_of(with_login_cookie(StatusCode::OK.into_response(), &public, Some("v"))),
            "__Host-authgate_login=v; Max-Age=3600; Path=/; HttpOnly; SameSite=Lax; Secure"
        );
        let (_dir, local) = gate("http://127.0.0.1:4788");
        assert_eq!(
            session_cookie(&local, Some("v")),
            "authgate_session=v; Max-Age=28800; Path=/; HttpOnly; SameSite=Lax"
        );
        assert_eq!(
            header_of(with_login_cookie(StatusCode::OK.into_response(), &local, Some("v"))),
            "authgate_login=v; Max-Age=3600; Path=/; HttpOnly; SameSite=Lax"
        );
    }

    #[test]
    fn cookies_are_read_by_name() {
        let mut headers = HeaderMap::new();
        headers.append(header::COOKIE, "a=1; __Host-authgate_session=abc".parse().unwrap());
        headers.append(header::COOKIE, "other=2".parse().unwrap());
        assert_eq!(read_cookie(&headers, "__Host-authgate_session").as_deref(), Some("abc"));
        assert_eq!(read_cookie(&headers, "authgate_session"), None);
    }

    #[test]
    fn sessions_are_stored_by_hash_and_expire() {
        let (_dir, gate) = gate("https://h.example");
        let sessions = Sessions::default();
        let pending = Entry::new(&gate, "kim", Stage::Setup);
        let value = sessions.start(None, pending, 1);
        assert!(sessions.lock().entries.keys().all(|key| *key != value));
        assert!(sessions.get(&value, 1).is_some());
        assert!(sessions.get(&value, 1 + PENDING_TTL).is_none());
        assert_eq!(sessions.len(), 0);
        assert!(sessions.lock().by_account.is_empty());
    }

    /// 바꿀 세션이 그 사이 지워졌으면(관리자가 계정을 멈추거나 재설정했으면) 새 세션을 만들지 않는다.
    #[test]
    fn replacing_a_removed_session_creates_nothing() {
        let (_dir, gate) = gate("https://h.example");
        let sessions = Sessions::default();
        let setup = sessions.start(None, Entry::new(&gate, "kim", Stage::Setup), 1);
        assert!(sessions.holds(&setup, "kim", 1));
        assert!(!sessions.holds(&setup, "lee", 1));
        sessions.remove_account("kim");
        assert!(!sessions.holds(&setup, "kim", 1));
        assert_eq!(sessions.replace(&setup, Entry::new(&gate, "kim", Stage::Done), 1), None);
        assert_eq!(sessions.len(), 0, "지워진 세션 자리에 로그인한 세션이 생겼다");

        // 남아 있으면 바꾸고, 옛 값은 더 쓸 수 없다. 다른 계정의 세션이나 만료된 세션으로는 바꾸지 않는다.
        let setup = sessions.start(None, Entry::new(&gate, "kim", Stage::Setup), 1);
        let done = sessions.replace(&setup, Entry::new(&gate, "kim", Stage::Done), 1).unwrap();
        assert!(sessions.get(&setup, 1).is_none());
        assert!(sessions.holds(&done, "kim", 1));
        assert_eq!(sessions.replace(&done, Entry::new(&gate, "lee", Stage::Done), 1), None);
        let pending = sessions.start(None, Entry::new(&gate, "kim", Stage::Setup), 1);
        assert_eq!(sessions.replace(&pending, Entry::new(&gate, "kim", Stage::Done), 1 + PENDING_TTL), None);
    }

    #[test]
    fn pending_limit_only_touches_the_same_account() {
        let (_dir, gate) = gate("https://h.example");
        let sessions = Sessions::default();
        let lee = sessions.start(None, Entry::new(&gate, "lee", Stage::Totp { then_setup: false }), 1);
        let done = sessions.start(None, Entry::new(&gate, "kim", Stage::Done), 1);
        let first = sessions.start(None, Entry::new(&gate, "kim", Stage::Setup), 1);
        for _ in 0..10 {
            sessions.start(None, Entry::new(&gate, "kim", Stage::Setup), 1);
        }
        assert!(sessions.get(&lee, 1).is_some(), "다른 계정의 로그인 중 세션을 버렸다");
        assert!(sessions.get(&done, 1).is_some(), "로그인을 마친 세션을 버렸다");
        assert!(sessions.get(&first, 1).is_none());
        assert_eq!(sessions.len(), 2 + MAX_PENDING_PER_ACCOUNT);

        let other = Sessions::default();
        assert_ne!(sessions.login_csrf("abc"), other.login_csrf("abc"));
        assert_eq!(sessions.login_csrf("abc"), sessions.login_csrf("abc"));
        assert_ne!(sessions.login_csrf("abc"), sessions.login_csrf("abd"));
    }
}
