//! 작업공간 체크포인트: 내용 해시와 스냅샷 복사본.

use std::path::{Path, PathBuf};

use anyhow::Result;
use sha2::{Digest, Sha256};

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
