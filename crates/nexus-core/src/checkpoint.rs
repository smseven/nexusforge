//! 작업공간 체크포인트: 내용 해시와 스냅샷 복사본.
//!
//! 빌드 캐시 폴더는 작업 결과가 아니다. Cache Directory Tagging 규약의 `CACHEDIR.TAG` 가 있는 폴더는
//! 파일 목록, 해시, 스냅샷에서 건너뛴다. cargo 는 `target/` 에 이 표시를 스스로 남기고,
//! 샌드박스 이미지(`templates/images`)는 도구의 캐시 폴더에 남긴다.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use sha2::{Digest, Sha256};

/// `CACHEDIR.TAG` 의 첫머리. 이 글로 시작해야 캐시 폴더로 본다(규약).
const CACHEDIR_SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// 빌드 캐시 폴더인지: 바로 아래에 규약의 서명으로 시작하는 `CACHEDIR.TAG` 가 있다.
pub fn is_cache_dir(dir: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(dir.join("CACHEDIR.TAG")) else { return false };
    let mut head = [0u8; CACHEDIR_SIGNATURE.len()];
    file.read_exact(&mut head).is_ok() && head == CACHEDIR_SIGNATURE
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        // 링크(심볼릭 링크, 정션)는 따라가지 않는다. 작업 폴더 밖을 가리킬 수 있다.
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if is_cache_dir(&path) {
                continue;
            }
            collect(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

/// 작업공간의 파일 경로 목록(작업공간 기준 상대 경로, 정렬됨)
pub fn list_files(workspace: &Path) -> Result<Vec<String>> {
    let mut files = Vec::new();
    collect(workspace, &mut files)?;
    files.sort();
    Ok(files
        .iter()
        .map(|f| f.strip_prefix(workspace).unwrap_or(f).to_string_lossy().replace('\\', "/"))
        .collect())
}

/// 작업공간의 모든 파일(경로+내용)을 해시한다. (해시 앞 12자리, 파일 수)
pub fn hash_workspace(workspace: &Path) -> Result<(String, usize)> {
    let mut files = Vec::new();
    collect(workspace, &mut files)?;
    files.sort();
    let mut hasher = Sha256::new();
    for file in &files {
        let rel = file.strip_prefix(workspace).unwrap_or(file).to_string_lossy().replace('\\', "/");
        hasher.update(rel.as_bytes());
        hasher.update([0]);
        hasher.update(std::fs::read(file)?);
        hasher.update([0]);
    }
    let hash = hex::encode(hasher.finalize());
    Ok((hash[..12].to_string(), files.len()))
}

/// 작업공간을 `dest` 로 통째로 복사한다.
pub fn snapshot(workspace: &Path, dest: &Path) -> Result<()> {
    let mut files = Vec::new();
    collect(workspace, &mut files)?;
    for file in files {
        let rel = file.strip_prefix(workspace).unwrap_or(&file);
        let target = dest.join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&file, &target)?;
    }
    Ok(())
}

/// 체크포인트 폴더 이름으로 쓸 수 있는 이름인지. 감사 로그에서 읽은 이름을 경로로 쓰기 전에 확인한다.
pub fn is_snapshot_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 120 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// 작업공간을 사본(`source`)과 같은 상태로 되돌린다: 사본에 없는 파일은 지우고, 있는 파일은 사본의 내용으로 바꾼다.
/// 빌드 캐시 폴더와 링크는 건드리지 않는다. 링크를 거쳐야 쓸 수 있는 파일이 하나라도 있으면 아무것도 바꾸지 않고 실패한다.
pub fn restore(workspace: &Path, source: &Path) -> Result<()> {
    if !source.is_dir() {
        bail!("체크포인트 사본이 없습니다");
    }
    let wanted = list_files(source)?;
    let current = list_files(workspace)?;
    let resolve = |rel: &String| {
        crate::guardrails::resolve_within(workspace, rel).map_err(|v| anyhow!("'{rel}' 을(를) 되돌릴 수 없습니다: {}", v.detail))
    };
    // 바꾸기 전에 모든 경로를 확인한다. 중간에 멈춰 반쯤 되돌린 상태가 되지 않게 한다.
    let writes = wanted.iter().map(|rel| Ok((rel, resolve(rel)?))).collect::<Result<Vec<_>>>()?;
    let keep: std::collections::HashSet<&String> = wanted.iter().collect();
    let removes = current.iter().filter(|rel| !keep.contains(rel)).map(resolve).collect::<Result<Vec<_>>>()?;
    for path in removes {
        std::fs::remove_file(&path).with_context(|| format!("{} 을(를) 지우지 못했습니다", path.display()))?;
        // 비게 된 폴더도 지운다. 사본에서 파일인 이름이 폴더로 남아 있을 수 있다.
        let mut parent = path.parent();
        while let Some(dir) = parent.filter(|d| *d != workspace && d.starts_with(workspace)) {
            if std::fs::remove_dir(dir).is_err() {
                break;
            }
            parent = dir.parent();
        }
    }
    for (rel, path) in writes {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(source.join(rel), &path).with_context(|| format!("{rel} 을(를) 되돌리지 못했습니다"))?;
    }
    Ok(())
}

/// 작업공간에서 지정한 파일(상대 경로)만 `dest` 로 복사한다. 저장소를 연결한 실행은 바뀐 파일만 남긴다.
pub fn snapshot_files(workspace: &Path, files: &[String], dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest)?;
    for rel in files {
        // 경로 중간이나 끝의 링크(심볼릭 링크, 정션)와 작업공간 이탈 경로는 복사하지 않는다.
        let Ok(source) = crate::guardrails::resolve_within(workspace, rel) else { continue };
        if !std::fs::symlink_metadata(&source).is_ok_and(|m| m.is_file()) {
            continue;
        }
        let target = dest.join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&source, &target)?;
    }
    Ok(())
}
