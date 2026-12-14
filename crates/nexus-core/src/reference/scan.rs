//! 참조 문서 폴더를 훑어 목록을 만들고, 상대 경로를 폴더 안의 실제 파일로 바꾼다.

use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::convert::{detect, is_encrypted_office};
use super::{DocKind, SkipReason, DOCUMENT_MAX, MAX_ENTRIES, MAX_WALK_DEPTH, MAX_WALK_FILES};
use crate::attachments::{IMAGE_MAX, PDF_MAX, TEXT_MAX};
use crate::config::HarnessConfig;
use crate::guardrails;

/// 목록의 문서 하나
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocEntry {
    /// 문서 폴더 기준 상대 경로(`/` 구분)
    pub path: String,
    pub kind: DocKind,
    pub bytes: u64,
    /// `항상`(또는 `always`) 폴더 아래에 있다
    pub always: bool,
}

/// 목록에서 뺀 파일과 그 이유
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub path: String,
    pub reason: SkipReason,
}

#[derive(Debug, Clone)]
pub struct Index {
    pub folder: PathBuf,
    /// 경로순
    pub docs: Vec<DocEntry>,
    pub skipped: Vec<Skipped>,
}

/// 훑지 않는 이름: 숨김 항목과 빌드·의존성 폴더
fn ignored(name: &str) -> bool {
    name.starts_with('.') || name == "node_modules" || name == "target"
}

fn is_always(rel: &str) -> bool {
    match rel.split_once('/') {
        Some((first, _)) => first == "항상" || first.eq_ignore_ascii_case("always"),
        None => false,
    }
}

fn size_limit(kind: DocKind) -> u64 {
    (match kind {
        DocKind::Text => TEXT_MAX,
        DocKind::Document => DOCUMENT_MAX,
        DocKind::Pdf => PDF_MAX,
        DocKind::Image => IMAGE_MAX,
    }) as u64
}

fn read_head(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut head = vec![0u8; 4096];
    let mut file = std::fs::File::open(path)?;
    let mut filled = 0;
    while filled < head.len() {
        match file.read(&mut head[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    head.truncate(filled);
    Ok(head)
}

/// 폴더를 따라 내려가며 파일을 모은다. 파일이 너무 많으면 false 를 돌려주고 멈춘다.
fn walk(dir: &Path, prefix: &str, depth: usize, files: &mut Vec<(String, PathBuf, u64)>) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return true };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if ignored(&name) {
            continue;
        }
        // 링크(심볼릭 링크, 정션)는 따라가지 않는다. 폴더 밖을 가리킬 수 있다.
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else { continue };
        if meta.file_type().is_symlink() {
            continue;
        }
        let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        if meta.is_dir() {
            if depth < MAX_WALK_DEPTH && !walk(&entry.path(), &rel, depth + 1, files) {
                return false;
            }
        } else if meta.is_file() {
            if files.len() >= MAX_WALK_FILES {
                return false;
            }
            files.push((rel, entry.path(), meta.len()));
        }
    }
    true
}

/// 문서 폴더를 훑는다. 폴더가 없거나 폴더가 아니면 오류다.
pub fn scan(folder: &Path, cfg: &HarnessConfig) -> Result<Index> {
    crate::folders::reject_unc(folder)?;
    let folder = folder.canonicalize().with_context(|| format!("참조 문서 폴더를 찾을 수 없습니다: {}", folder.display()))?;
    if !folder.is_dir() {
        bail!("참조 문서 폴더가 폴더가 아닙니다: {}", folder.display());
    }
    let mut files = Vec::new();
    if !walk(&folder, "", 1, &mut files) {
        bail!(
            "폴더에 파일이 너무 많습니다({MAX_WALK_FILES}개 초과). 참조 문서만 모아 둔 폴더를 고르세요: {}",
            folder.display()
        );
    }
    // 상한에 걸려도 `항상` 폴더의 문서는 남도록 먼저 담는다. 그 안에서는 경로순이다.
    files.sort_by(|a, b| (!is_always(&a.0), &a.0).cmp(&(!is_always(&b.0), &b.0)));

    let mut docs = Vec::new();
    let mut skipped = Vec::new();
    for (rel, path, bytes) in files {
        let mut skip = |reason| skipped.push(Skipped { path: rel.clone(), reason });
        if guardrails::check_path(cfg, &rel).is_some() {
            skip(SkipReason::Protected);
            continue;
        }
        let head = read_head(&path).unwrap_or_default();
        let Some(kind) = detect(&rel, &head) else {
            let encrypted = bytes <= DOCUMENT_MAX as u64 && is_encrypted_office(&rel, &head, &path);
            skip(if encrypted { SkipReason::Encrypted } else { SkipReason::Format });
            continue;
        };
        if bytes > size_limit(kind) {
            skip(SkipReason::Size);
            continue;
        }
        if docs.len() >= MAX_ENTRIES {
            skip(SkipReason::Limit);
            continue;
        }
        docs.push(DocEntry { always: is_always(&rel), path: rel, kind, bytes });
    }
    docs.sort_by(|a, b| a.path.cmp(&b.path));
    skipped.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Index { folder, docs, skipped })
}

/// 상대 경로를 문서 폴더 안의 실제 파일로 바꾼다. 폴더 밖을 가리키거나 링크를 거치면 오류다.
pub fn resolve(folder: &Path, rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(rel);
    let escapes = rel.is_empty()
        || rel_path.is_absolute()
        || rel.starts_with('/')
        || rel.starts_with('\\')
        || rel.contains(':')
        || rel_path.components().any(|c| !matches!(c, Component::Normal(_)));
    if escapes {
        bail!("참조 문서 폴더 밖의 경로입니다");
    }
    let root = folder.canonicalize().context("참조 문서 폴더를 찾을 수 없습니다")?;
    let mut current = root.clone();
    for part in rel_path.components() {
        let name = part.as_os_str().to_string_lossy();
        if ignored(&name) {
            bail!("참조 문서가 아닙니다");
        }
        current.push(part);
        let meta = std::fs::symlink_metadata(&current).map_err(|_| anyhow::anyhow!("그런 참조 문서가 없습니다"))?;
        if meta.file_type().is_symlink() {
            bail!("링크는 읽지 않습니다");
        }
    }
    let real = current.canonicalize().map_err(|_| anyhow::anyhow!("그런 참조 문서가 없습니다"))?;
    if !real.starts_with(&root) || !real.is_file() {
        bail!("참조 문서 폴더 밖의 경로입니다");
    }
    Ok(real)
}
