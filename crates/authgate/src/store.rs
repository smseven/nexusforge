//! 계정·클라이언트·토큰 묶음의 저장과 감사 기록.
//!
//! 저장은 [`Store`] 트레이트 뒤에 둔다. 기본 구현 [`FileStore`] 는 JSON 파일을 쓰고,
//! 다른 앱은 DB 구현으로 바꿀 수 있다. 토큰은 SHA-256 해시로만 담는다.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// 로그인할 수 있는 계정.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub email: String,
    /// argon2id PHC 문자열.
    pub password_hash: String,
    pub totp_secret: Option<String>,
    /// 마지막으로 받아들인 OTP 의 시간 단계. 같은 코드를 두 번 받지 않으려고 둔다.
    pub totp_last_step: u64,
    pub role: String,
    pub disabled: bool,
    pub must_change_password: bool,
    pub created_at: u64,
    pub last_login_at: Option<u64>,
}

/// 동적 등록된 OAuth 클라이언트.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Client {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
    pub created_at: u64,
    pub last_used_at: Option<u64>,
}

/// 발급한 토큰 묶음. 토큰은 해시로만 담는다.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Grant {
    pub grant_id: String,
    /// 갱신으로 이어진 묶음들이 함께 갖는 값. 재사용을 들키면 이 값으로 모두 폐기한다.
    pub family_id: String,
    pub account_id: String,
    pub client_id: String,
    pub scopes: Vec<String>,
    pub access_hash: String,
    pub access_expires: u64,
    pub refresh_hash: String,
    pub refresh_expires: u64,
    pub created_at: u64,
    pub last_used_at: u64,
}

/// 감사 기록 한 줄.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub at: u64,
    pub kind: String,
    pub account_id: Option<String>,
    pub client_id: Option<String>,
    pub addr: Option<String>,
    pub detail: Option<String>,
}

/// 계정·클라이언트·토큰 묶음의 저장소. 목록은 통째로 읽고 통째로 쓴다.
pub trait Store: Send + Sync {
    fn accounts(&self) -> Result<Vec<Account>>;
    fn save_accounts(&self, all: &[Account]) -> Result<()>;
    fn clients(&self) -> Result<Vec<Client>>;
    fn save_clients(&self, all: &[Client]) -> Result<()>;
    fn grants(&self) -> Result<Vec<Grant>>;
    fn save_grants(&self, all: &[Grant]) -> Result<()>;
    /// 감사 기록을 한 줄 덧붙인다.
    fn audit(&self, entry: &AuditEntry) -> Result<()>;
}

/// 저장소와, 목록을 읽어 고친 뒤 다시 쓰는 동안 쥐는 목록별 잠금.
///
/// [`Store`] 는 목록을 통째로 읽고 쓰므로, 읽고-고치고-쓰는 동안 그 목록의 잠금을 쥐어야
/// 동시에 고친 내용을 잃지 않는다. 둘 이상을 쥘 때는 계정 → 클라이언트 → 토큰 묶음 순서로 쥔다.
pub struct Ledger {
    pub store: Arc<dyn Store>,
    accounts: Mutex<()>,
    clients: Mutex<()>,
    grants: Mutex<()>,
}

impl Ledger {
    pub fn new(store: Arc<dyn Store>) -> Self {
        Self {
            store,
            accounts: Mutex::new(()),
            clients: Mutex::new(()),
            grants: Mutex::new(()),
        }
    }

    /// 계정 목록을 고치는 동안 쥔다.
    pub fn hold_accounts(&self) -> MutexGuard<'_, ()> {
        self.accounts.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 클라이언트 목록을 고치는 동안 쥔다.
    pub fn hold_clients(&self) -> MutexGuard<'_, ()> {
        self.clients.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 토큰 묶음 목록을 고치는 동안 쥔다.
    pub fn hold_grants(&self) -> MutexGuard<'_, ()> {
        self.grants.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// 폴더 하나에 `accounts.json`, `clients.json`, `grants.json`, `audit.jsonl` 을 두는 저장소.
/// 파일마다 잠금이 하나씩 있다.
pub struct FileStore {
    dir: PathBuf,
    accounts: Mutex<()>,
    clients: Mutex<()>,
    grants: Mutex<()>,
    audit: Mutex<()>,
}

impl FileStore {
    /// 폴더가 없으면 만든다.
    pub fn new(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir).with_context(|| format!("{} 폴더를 만들지 못했다", dir.display()))?;
        Ok(Self {
            dir: dir.to_path_buf(),
            accounts: Mutex::new(()),
            clients: Mutex::new(()),
            grants: Mutex::new(()),
            audit: Mutex::new(()),
        })
    }

    fn read<T: DeserializeOwned>(&self, lock: &Mutex<()>, name: &str) -> Result<Vec<T>> {
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.dir.join(name);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).with_context(|| format!("{} 를 읽지 못했다", path.display())),
        };
        serde_json::from_str(&text).with_context(|| format!("{} 의 형식이 잘못되었다", path.display()))
    }

    /// 같은 폴더의 임시 파일에 쓴 뒤 이름을 바꾼다. 쓰다가 멈춰도 원래 파일은 온전하다.
    fn write<T: Serialize>(&self, lock: &Mutex<()>, name: &str, all: &[T]) -> Result<()> {
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.dir.join(name);
        let tmp = self.dir.join(format!("{name}.tmp"));
        let text = serde_json::to_string_pretty(all)?;
        let written = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, &path)
        })();
        if let Err(e) = written {
            let _ = fs::remove_file(&tmp);
            return Err(e).with_context(|| format!("{} 를 쓰지 못했다", path.display()));
        }
        Ok(())
    }
}

impl Store for FileStore {
    fn accounts(&self) -> Result<Vec<Account>> {
        self.read(&self.accounts, "accounts.json")
    }

    fn save_accounts(&self, all: &[Account]) -> Result<()> {
        self.write(&self.accounts, "accounts.json", all)
    }

    fn clients(&self) -> Result<Vec<Client>> {
        self.read(&self.clients, "clients.json")
    }

    fn save_clients(&self, all: &[Client]) -> Result<()> {
        self.write(&self.clients, "clients.json", all)
    }

    fn grants(&self) -> Result<Vec<Grant>> {
        self.read(&self.grants, "grants.json")
    }

    fn save_grants(&self, all: &[Grant]) -> Result<()> {
        self.write(&self.grants, "grants.json", all)
    }

    fn audit(&self, entry: &AuditEntry) -> Result<()> {
        let _held = self.audit.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.dir.join("audit.jsonl");
        let mut line = serde_json::to_string(entry)?;
        line.push('\n');
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .and_then(|mut file| file.write_all(line.as_bytes()))
            .with_context(|| format!("{} 에 덧붙이지 못했다", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: &str) -> Account {
        Account {
            id: id.into(),
            name: "이름".into(),
            email: format!("{id}@h.example"),
            password_hash: "$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA".into(),
            totp_secret: None,
            totp_last_step: 0,
            role: "viewer".into(),
            disabled: false,
            must_change_password: true,
            created_at: 10,
            last_login_at: None,
        }
    }

    fn json<T: serde::Serialize>(value: &T) -> serde_json::Value {
        serde_json::to_value(value).unwrap()
    }

    fn files_in(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn file_store_round_trips_and_writes_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(&dir.path().join("data")).unwrap();
        assert!(store.accounts().unwrap().is_empty());
        assert!(store.clients().unwrap().is_empty());
        assert!(store.grants().unwrap().is_empty());

        let accounts = vec![account("a1"), account("a2")];
        store.save_accounts(&accounts).unwrap();
        store.save_accounts(&accounts).unwrap();
        let clients = vec![Client {
            client_id: "c1".into(),
            client_name: "클라이언트".into(),
            redirect_uris: vec!["https://app.example/cb".into()],
            created_at: 1,
            last_used_at: Some(2),
        }];
        store.save_clients(&clients).unwrap();
        let grants = vec![Grant {
            grant_id: "g1".into(),
            family_id: "f1".into(),
            account_id: "a1".into(),
            client_id: "c1".into(),
            scopes: vec!["demo:read".into()],
            access_hash: "aa".into(),
            access_expires: 100,
            refresh_hash: "bb".into(),
            refresh_expires: 200,
            created_at: 1,
            last_used_at: 3,
        }];
        store.save_grants(&grants).unwrap();

        assert_eq!(json(&store.accounts().unwrap()), json(&accounts));
        assert_eq!(json(&store.clients().unwrap()), json(&clients));
        assert_eq!(json(&store.grants().unwrap()), json(&grants));

        let names = files_in(&dir.path().join("data"));
        assert_eq!(names, ["accounts.json", "clients.json", "grants.json"]);
        assert!(names.iter().all(|n| !n.ends_with(".tmp")));
    }

    #[test]
    fn audit_appends_one_json_line_per_entry() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::new(dir.path()).unwrap();
        for kind in ["login", "logout"] {
            store
                .audit(&AuditEntry {
                    at: 5,
                    kind: kind.into(),
                    account_id: Some("a1".into()),
                    client_id: None,
                    addr: Some("127.0.0.1".into()),
                    detail: None,
                })
                .unwrap();
        }
        let text = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        let kinds: Vec<String> = lines
            .iter()
            .map(|l| serde_json::from_str::<AuditEntry>(l).unwrap().kind)
            .collect();
        assert_eq!(kinds, ["login", "logout"]);
        assert!(text.ends_with('\n'));
    }
}
