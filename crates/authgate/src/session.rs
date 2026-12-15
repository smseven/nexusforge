//! 브라우저 세션의 상태: 로그인 단계, CSRF 토큰, 쿠키.
//!
//! 세션은 메모리에만 두고 쿠키 값의 SHA-256 으로 찾는다. 로그인 단계가 바뀔 때마다 쿠키 값을
//! 새로 만든다. 계정은 요청마다 다시 읽어 비활성 계정의 세션은 바로 지운다.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use axum::http::header::{self, HeaderValue};
use axum::http::HeaderMap;
use axum::response::Response;

use crate::accounts::{AccountView, TotpSetup};
use crate::http::{blocking, Gate};
use crate::secret::{random_token, sha256_hex};

/// 메모리에 두는 세션의 상한. 넘으면 로그인을 마치지 않은 것부터 버린다.
const MAX_SESSIONS: usize = 10_000;
/// 로그인 절차를 마치기 전 세션의 수명(초).
const PENDING_TTL: u64 = 1800;

/// 세션이 로그인 절차의 어디에 있는가.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// 로그인 폼만 본 세션. CSRF 토큰을 쥐려고 둔다.
    Anonymous,
    /// 비밀번호를 맞혔고 TOTP 코드가 남았다. `then_setup` 이면 그 뒤에 비밀번호 변경도 남았다.
    Totp { then_setup: bool },
    /// 비밀번호 변경이나 TOTP 등록이 남았다.
    Setup,
    /// 로그인을 마쳤다.
    Done,
}

#[derive(Clone)]
pub(crate) struct Entry {
    /// `Anonymous` 면 비어 있다.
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

/// 쿠키 값의 SHA-256 → 세션.
#[derive(Default)]
pub(crate) struct Sessions(Mutex<HashMap<String, Entry>>);

impl Sessions {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn get(&self, value: &str, now: u64) -> Option<Entry> {
        let key = sha256_hex(value);
        let mut map = self.lock();
        let entry = map.get(&key)?.clone();
        if entry.expires <= now {
            map.remove(&key);
            return None;
        }
        Some(entry)
    }

    /// 새 세션을 두고 쿠키 값을 돌려준다. `replacing` 의 세션은 지운다.
    pub(crate) fn start(&self, replacing: Option<&str>, entry: Entry, now: u64) -> String {
        let value = random_token();
        let mut map = self.lock();
        if let Some(old) = replacing {
            map.remove(&sha256_hex(old));
        }
        if map.len() >= MAX_SESSIONS {
            map.retain(|_, e| e.expires > now);
        }
        if map.len() >= MAX_SESSIONS {
            let victim = map
                .iter()
                .min_by_key(|(_, e)| (e.stage == Stage::Done, e.expires))
                .map(|(key, _)| key.clone());
            if let Some(key) = victim {
                map.remove(&key);
            }
        }
        map.insert(sha256_hex(&value), entry);
        value
    }

    pub(crate) fn set_totp(&self, value: &str, totp: Option<TotpSetup>) {
        if let Some(entry) = self.lock().get_mut(&sha256_hex(value)) {
            entry.totp = totp;
        }
    }

    pub(crate) fn remove(&self, value: &str) {
        self.lock().remove(&sha256_hex(value));
    }

    /// `account_id` 의 세션 중 `keep` 말고 모두 지운다.
    pub(crate) fn remove_others(&self, account_id: &str, keep: &str) {
        let keep = sha256_hex(keep);
        self.lock().retain(|key, e| *key == keep || e.account_id != account_id);
    }
}

fn cookie_name(gate: &Gate) -> &'static str {
    if gate.config().insecure() {
        "authgate_session"
    } else {
        "__Host-authgate_session"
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

/// 세션 쿠키를 심는다. `value` 가 `None` 이면 지운다.
pub(crate) fn with_cookie(mut response: Response, gate: &Gate, value: Option<&str>) -> Response {
    let secure = if gate.config().insecure() { "" } else { "; Secure" };
    let (value, max_age) = match value {
        Some(value) => (value, gate.config().session_ttl),
        None => ("", 0),
    };
    let cookie = format!(
        "{}={value}; Max-Age={max_age}; Path=/; HttpOnly; SameSite=Lax{secure}",
        cookie_name(gate)
    );
    if let Ok(cookie) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

/// 요청의 세션(쿠키 값, 세션). 단계는 가리지 않는다.
pub(crate) fn current(gate: &Gate, headers: &HeaderMap) -> Option<(String, Entry)> {
    let value = read_cookie(headers, cookie_name(gate))?;
    let entry = gate.sessions().get(&value, gate.clock().now())?;
    Some((value, entry))
}

/// 로그인을 마친 세션과 그 계정.
pub(crate) struct Established {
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
    Some(Established { entry, account })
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

    fn set_cookie(gate: &Gate, value: Option<&str>) -> String {
        let response = with_cookie(StatusCode::OK.into_response(), gate, value);
        response.headers()[header::SET_COOKIE].to_str().unwrap().to_string()
    }

    #[test]
    fn session_cookie_attributes() {
        let (_dir, public) = gate("https://h.example");
        assert_eq!(
            set_cookie(&public, Some("v")),
            "__Host-authgate_session=v; Max-Age=28800; Path=/; HttpOnly; SameSite=Lax; Secure"
        );
        assert_eq!(
            set_cookie(&public, None),
            "__Host-authgate_session=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax; Secure"
        );
        let (_dir, local) = gate("http://127.0.0.1:4788");
        assert_eq!(
            set_cookie(&local, Some("v")),
            "authgate_session=v; Max-Age=28800; Path=/; HttpOnly; SameSite=Lax"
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
        let value = sessions.start(None, Entry::new(&gate, "", Stage::Anonymous), 1);
        assert!(sessions.lock().keys().all(|key| *key != value));
        assert!(sessions.get(&value, 1).is_some());
        assert!(sessions.get(&value, 1 + PENDING_TTL).is_none());
        assert!(sessions.lock().is_empty());
    }
}
