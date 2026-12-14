//! 설치판의 콘텐츠(SOP·스킬·템플릿·harness.toml·engines.toml)를 사용자 데이터 폴더로 옮겨 쓴다.
//!
//! 설치 폴더는 읽기 전용이거나 업데이트 때 통째로 바뀐다. 개선 제안을 승인하면 스킬과 harness.toml 이
//! 바뀌므로, 실제로 읽고 쓰는 콘텐츠는 사용자 데이터 폴더에 둔다. 앱을 켤 때마다 설치본과 맞춘다:
//! - 사용자 폴더에 없는 파일은 설치본에서 복사한다(새로 추가된 SOP·스킬 포함).
//! - 사용자가 고치지 않은 파일은 새 설치본으로 바꾼다(업데이트 반영).
//! - 사용자가 고친 파일(승인한 개선 제안 포함)과 지운 파일, 사용자가 만든 파일은 그대로 둔다.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

/// 설치본에서 옮겨 오는 항목
const ITEMS: [&str; 5] = ["sops", "skills", "templates", "harness.toml", "engines.toml"];
/// 마지막으로 옮겨 온 설치본 파일의 해시를 적어 두는 파일
const MANIFEST: &str = ".bundled.json";

fn hash(path: &Path) -> Option<String> {
    let data = std::fs::read(path).ok()?;
    Some(hex::encode(Sha256::digest(&data)))
}

fn walk(base: &Path, rel: &str, out: &mut Vec<String>) {
    let path = base.join(rel);
    let Ok(meta) = std::fs::symlink_metadata(&path) else { return };
    if meta.is_dir() {
        let Ok(entries) = std::fs::read_dir(&path) else { return };
        let mut names: Vec<String> = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        for name in names {
            walk(base, &format!("{rel}/{name}"), out);
        }
    } else if meta.is_file() {
        out.push(rel.to_string());
    }
}

/// 설치본(`bundled`)을 사용자 폴더(`user`)와 맞춘다. 바꾼 파일 수를 돌려준다.
pub fn sync_bundled(bundled: &Path, user: &Path) -> Result<usize> {
    std::fs::create_dir_all(user)?;
    let manifest_path = user.join(MANIFEST);
    let mut manifest: BTreeMap<String, String> = std::fs::read_to_string(&manifest_path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let mut files = Vec::new();
    for item in ITEMS {
        walk(bundled, item, &mut files);
    }
    let mut changed = 0;
    for rel in files {
        let Some(new_hash) = hash(&bundled.join(&rel)) else { continue };
        let target = user.join(&rel);
        let known = manifest.get(&rel).cloned();
        let current = hash(&target);
        let copy = match (&current, &known) {
            // 처음 보는 파일이다.
            (None, None) => true,
            // 전에 옮겨 왔는데 없어졌다: 사용자가 지웠다.
            (None, Some(_)) => false,
            // 사용자가 고치지 않았고 설치본이 바뀌었다.
            (Some(current), Some(known)) => current == known && *known != new_hash,
            // 옮겨 온 기록 없이 이미 있다(사용자가 만든 같은 이름의 파일). 건드리지 않는다.
            (Some(_), None) => false,
        };
        if copy {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(bundled.join(&rel), &target).with_context(|| format!("{rel} 을(를) 옮기지 못했습니다"))?;
            manifest.insert(rel, new_hash);
            changed += 1;
        } else if current.as_deref() == Some(new_hash.as_str()) {
            manifest.insert(rel, new_hash);
        }
    }
    crate::fsutil::write_atomic(&manifest_path, serde_json::to_string_pretty(&manifest)?.as_bytes())?;
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(root: &Path, rel: &str) -> Option<String> {
        std::fs::read_to_string(root.join(rel)).ok()
    }

    #[test]
    fn keeps_user_changes_and_applies_updates_to_untouched_files() {
        let base = std::env::temp_dir().join(format!("nexus-content-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (bundled, user) = (base.join("bundled"), base.join("user"));
        put(&bundled, "harness.toml", "v1");
        put(&bundled, "skills/a/SKILL.md", "a1");
        put(&bundled, "skills/b/SKILL.md", "b1");
        put(&bundled, "sops/x.yaml", "x1");
        put(&bundled, "README.md", "옮기지 않는다");
        assert_eq!(sync_bundled(&bundled, &user).unwrap(), 4);
        assert_eq!(read(&user, "harness.toml").as_deref(), Some("v1"));
        assert_eq!(read(&user, "README.md"), None);

        // 사용자가 harness.toml 을 고치고(승인한 개선 제안), 스킬 b 를 지우고, 스킬 c 를 만든다.
        put(&user, "harness.toml", "v1 + 승인한 규칙");
        std::fs::remove_dir_all(user.join("skills/b")).unwrap();
        put(&user, "skills/c/SKILL.md", "사용자 스킬");
        // 새 버전: 모든 파일이 바뀌고 SOP 하나가 늘었다.
        put(&bundled, "harness.toml", "v2");
        put(&bundled, "skills/a/SKILL.md", "a2");
        put(&bundled, "skills/b/SKILL.md", "b2");
        put(&bundled, "sops/x.yaml", "x2");
        put(&bundled, "sops/y.yaml", "y1");
        assert_eq!(sync_bundled(&bundled, &user).unwrap(), 3);
        assert_eq!(read(&user, "harness.toml").as_deref(), Some("v1 + 승인한 규칙"), "고친 파일은 그대로");
        assert_eq!(read(&user, "skills/a/SKILL.md").as_deref(), Some("a2"), "고치지 않은 파일은 새 버전으로");
        assert_eq!(read(&user, "skills/b/SKILL.md"), None, "지운 파일은 되살리지 않는다");
        assert_eq!(read(&user, "skills/c/SKILL.md").as_deref(), Some("사용자 스킬"));
        assert_eq!((read(&user, "sops/x.yaml").as_deref(), read(&user, "sops/y.yaml").as_deref()), (Some("x2"), Some("y1")));

        // 다시 켜도 아무것도 바뀌지 않는다.
        assert_eq!(sync_bundled(&bundled, &user).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&base);
    }
}
