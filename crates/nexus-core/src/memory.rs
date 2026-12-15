//! 장기 메모리. 대화가 끝나도 남는 결정 사항과 프로젝트 사실을 파일(JSONL)에 쌓고,
//! 다음 대화의 프롬프트에 싣는다. 사람이 Studio 에서 보고 지울 수 있다.
//!
//! 메모는 두 범위로 나뉜다. 모든 프로젝트에 쓰는 것은 `memory/memory.jsonl` 에, 기존 저장소를 연결한 실행에서만
//! 쓰는 것은 저장소마다 `memory/repos/<저장소 경로의 해시>.jsonl` 에 둔다. 다른 저장소의 규칙이 섞이지 않는다.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::guardrails::scan_secrets;

/// 메모 하나의 최대 길이(문자)
const ENTRY_LIMIT: usize = 400;
/// 프롬프트에 싣는 최대 분량(문자). 넘으면 최근 것부터 채운다.
const PROMPT_BUDGET: usize = 4_000;

/// 메모를 쓰는 범위
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// 모든 프로젝트
    #[default]
    Global,
    /// 이 저장소를 연결한 실행만
    Repo,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryEntry {
    pub id: String,
    pub ts: u64,
    pub text: String,
    /// 이 메모를 남긴 대화 id
    pub session: String,
}

/// 저장소 경로를 파일 이름으로 쓸 수 있는 값으로 바꾼다. 같은 폴더를 다르게 적은 경로(구분자, Windows 의 대소문자)는 같은 값이 된다.
fn repo_key(source: &str) -> String {
    let path = source.replace('\\', "/");
    let path = path.trim_end_matches('/');
    let path = if cfg!(windows) { path.to_lowercase() } else { path.to_string() };
    hex::encode(Sha256::digest(path.as_bytes()))[..16].to_string()
}

/// 메모 파일을 고치는 동안 잡는 잠금. 대화 여럿이 동시에 메모를 남길 수 있다.
static WRITE: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone)]
pub struct MemoryStore {
    path: PathBuf,
}

impl MemoryStore {
    /// `<data>/memory/memory.jsonl`
    pub fn new(data_root: &Path) -> Self {
        Self { path: data_root.join("memory").join("memory.jsonl") }
    }

    /// 저장소 `source`(원본 저장소의 최상위 폴더)에서만 쓰는 메모
    pub fn for_repo(data_root: &Path, source: &str) -> Self {
        Self { path: data_root.join("memory").join("repos").join(format!("{}.jsonl", repo_key(source))) }
    }

    /// 범위에 맞는 저장소. 저장소를 연결하지 않았으면 전역뿐이다.
    pub fn scoped(data_root: &Path, source: Option<&str>, scope: Scope) -> Option<Self> {
        match (scope, source) {
            (Scope::Global, _) => Some(Self::new(data_root)),
            (Scope::Repo, Some(source)) => Some(Self::for_repo(data_root, source)),
            (Scope::Repo, None) => None,
        }
    }

    /// 메모를 다른 범위로 옮긴다. 옮길 곳에 같은 내용이 있으면 원래 것만 지운다.
    pub fn move_to(&self, id: &str, target: &Self) -> Result<bool> {
        if self.path == target.path {
            bail!("이미 그 범위의 메모입니다");
        }
        let Some(entry) = self.list().into_iter().find(|e| e.id == id) else { return Ok(false) };
        {
            let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
            let mut entries = target.list();
            if !entries.iter().any(|e| e.text == entry.text) {
                entries.push(entry);
                target.save_all(&entries)?;
            }
        }
        self.remove(id)
    }

    pub fn list(&self) -> Vec<MemoryEntry> {
        std::fs::read_to_string(&self.path)
            .map(|text| text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
            .unwrap_or_default()
    }

    fn save_all(&self, entries: &[MemoryEntry]) -> Result<()> {
        let mut text = String::new();
        for entry in entries {
            text.push_str(&serde_json::to_string(entry)?);
            text.push('\n');
        }
        crate::fsutil::write_atomic(&self.path, text.as_bytes())
    }

    /// 메모를 남긴다. 시크릿으로 보이는 값이 있거나 같은 내용이 이미 있으면 거부한다.
    pub fn add(&self, text: &str, session: &str) -> Result<MemoryEntry> {
        // 읽고-고치고-쓰는 사이에 다른 대화가 끼어들어 메모가 사라지지 않게 한다.
        let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            bail!("빈 메모는 남길 수 없습니다");
        }
        if text.chars().count() > ENTRY_LIMIT {
            bail!("메모는 {ENTRY_LIMIT}자 이내여야 합니다");
        }
        if let Some((_, kind)) = scan_secrets(&text).first() {
            bail!("시크릿으로 보이는 값({kind})은 메모리에 남길 수 없습니다");
        }
        let mut entries = self.list();
        if entries.iter().any(|e| e.text == text) {
            bail!("같은 내용이 이미 기억돼 있습니다");
        }
        let entry = MemoryEntry {
            id: uuid::Uuid::new_v4().simple().to_string()[..10].to_string(),
            ts: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0),
            text,
            session: session.to_string(),
        };
        entries.push(entry.clone());
        self.save_all(&entries)?;
        Ok(entry)
    }

    /// 메모를 지운다. 지웠으면 true.
    pub fn remove(&self, id: &str) -> Result<bool> {
        let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
        let entries = self.list();
        let kept: Vec<MemoryEntry> = entries.iter().filter(|e| e.id != id).cloned().collect();
        if kept.len() == entries.len() {
            return Ok(false);
        }
        self.save_all(&kept)?;
        Ok(true)
    }

    /// 프롬프트에 실을 메모 목록. 분량을 넘으면 오래된 것부터 뺀다.
    pub fn for_prompt(&self) -> Vec<String> {
        let mut used = 0;
        let mut picked: Vec<String> = Vec::new();
        for entry in self.list().iter().rev() {
            used += entry.text.chars().count();
            if used > PROMPT_BUDGET {
                break;
            }
            picked.push(entry.text.clone());
        }
        picked.reverse();
        picked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(name: &str) -> MemoryStore {
        let dir = std::env::temp_dir().join(format!("nexusforge-mem-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        MemoryStore::new(&dir)
    }

    #[test]
    fn adds_lists_and_removes_across_instances() {
        let s = store("basic");
        let a = s.add("  테스트는   node:test 로 작성한다 ", "s1").unwrap();
        assert_eq!(a.text, "테스트는 node:test 로 작성한다");
        s.add("모듈은 .mjs 확장자를 쓴다", "s2").unwrap();
        // 같은 파일을 보는 다른 인스턴스(다음 대화)에서도 보인다.
        let again = MemoryStore { path: s.path.clone() };
        assert_eq!(again.for_prompt(), ["테스트는 node:test 로 작성한다", "모듈은 .mjs 확장자를 쓴다"]);
        assert!(again.remove(&a.id).unwrap());
        assert!(!again.remove(&a.id).unwrap());
        assert_eq!(s.list().len(), 1);
    }

    #[test]
    fn repositories_keep_their_own_notes_and_notes_can_move_between_scopes() {
        let data = std::env::temp_dir().join(format!("nexusforge-mem-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let global = MemoryStore::new(&data);
        let rust = MemoryStore::for_repo(&data, "D:/work/rust-app");
        let next = MemoryStore::for_repo(&data, "D:/work/next-app");
        rust.add("cargo nextest 로 테스트한다", "s").unwrap();
        next.add("Biome 으로 린트한다", "s").unwrap();
        assert!(global.list().is_empty());
        assert_eq!(rust.for_prompt(), ["cargo nextest 로 테스트한다"]);
        assert_eq!(MemoryStore::for_repo(&data, "D:\\work\\rust-app\\").list().len(), 1, "같은 폴더를 다르게 적어도 같은 저장소다");
        let id = rust.list()[0].id.clone();
        assert!(rust.move_to(&id, &global).unwrap());
        assert!(rust.list().is_empty() && global.list().len() == 1);
        assert!(!rust.move_to(&id, &global).unwrap());
        assert!(global.move_to(&id, &global).is_err());
        assert!(MemoryStore::scoped(&data, None, Scope::Repo).is_none());
    }

    #[test]
    fn rejects_secrets_duplicates_and_oversized_entries() {
        let s = store("reject");
        assert!(s.add("API_KEY = \"abcdefgh12345678\" 를 쓴다", "s").is_err());
        assert!(s.add("", "s").is_err());
        assert!(s.add(&"가".repeat(401), "s").is_err());
        s.add("한 번만", "s").unwrap();
        assert!(s.add("한 번만", "s").is_err());
        assert_eq!(s.list().len(), 1);
    }

    #[test]
    fn prompt_keeps_the_most_recent_entries_within_budget() {
        let s = store("budget");
        for i in 0..15 {
            s.add(&format!("{i:02} {}", "가".repeat(390)), "s").unwrap();
        }
        let picked = s.for_prompt();
        assert_eq!(picked.len(), 10);
        assert!(picked.last().unwrap().starts_with("14 "));
        assert!(picked.first().unwrap().starts_with("05 "));
    }
}
