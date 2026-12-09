//! 훑은 목록을 프롬프트에 쓸 형태로 만든다: 항상 참조를 한도 안에서 배분하고, 넘친 문서를 알린다.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::convert::cached_text;
use super::scan::{DocEntry, Index, Skipped};
use super::{line_count, DocKind, SkipReason, ALWAYS_CHARS, ALWAYS_MEDIA_BYTES, ALWAYS_MEDIA_MAX};
use crate::attachments::Kind;

/// 문서 하나를 글로 바꾸는 데 주는 시간
const CONVERT_TIMEOUT: Duration = Duration::from_secs(10);
/// 이벤트와 API 에 싣는 제외 문서 수의 상한
const SKIPPED_SHOWN: usize = 50;

/// `항상` 폴더의 문서를 필요 시 참조로 옮긴 이유
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DemoteReason {
    /// 글자 한도를 넘었다
    Chars,
    /// 한 번에 넘길 수 있는 PDF·이미지 한도를 넘었다
    Media,
    /// 엔진이 PDF·이미지를 받지 않는다
    Engine,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Demoted {
    pub path: String,
    pub reason: DemoteReason,
}

/// 필요할 때 읽는 문서의 목록 항목
#[derive(Debug, Clone)]
pub struct OnDemand {
    pub entry: DocEntry,
    /// 글의 첫 제목 줄(없으면 첫 줄). PDF·이미지는 없다.
    pub title: Option<String>,
    pub lines: Option<usize>,
    /// 바꾼 글이 너무 길어 잘렸다
    pub truncated: bool,
    /// 이 엔진은 받지 못하는 PDF·이미지
    pub unreadable_by_engine: bool,
}

#[derive(Debug, Clone)]
pub struct Prepared {
    pub folder: PathBuf,
    /// 매 호출 프롬프트에 싣는 글: (경로, (글, 잘렸는지))
    pub always_text: Vec<(String, Arc<(String, bool)>)>,
    /// 매 호출 함께 넘기는 PDF·이미지
    pub always_media: Vec<DocEntry>,
    pub on_demand: Vec<OnDemand>,
    pub demoted: Vec<Demoted>,
    pub skipped: Vec<Skipped>,
    pub always_chars: usize,
    /// 읽을 수 있는 모든 문서(항상 참조와 필요 시 참조)
    entries: Vec<DocEntry>,
}

/// 이벤트와 API 에 싣는 요약. 내용은 없다.
#[derive(Debug, Clone)]
pub struct Summary {
    pub always: Vec<String>,
    pub on_demand: usize,
    pub always_chars: usize,
    pub demoted: Vec<Demoted>,
    pub skipped: Vec<Skipped>,
    pub skipped_more: usize,
}

fn media_kind(kind: DocKind) -> Option<Kind> {
    match kind {
        DocKind::Pdf => Some(Kind::Pdf),
        DocKind::Image => Some(Kind::Image),
        _ => None,
    }
}

fn title_of(text: &str) -> Option<String> {
    let line = text
        .lines()
        .find(|l| l.trim_start().starts_with('#'))
        .or_else(|| text.lines().find(|l| !l.trim().is_empty()))?;
    Some(line.trim().trim_start_matches('#').trim().chars().take(80).collect())
}

async fn convert(folder: &std::path::Path, entry: &DocEntry) -> Option<Arc<(String, bool)>> {
    let path = super::scan::resolve(folder, &entry.path).ok()?;
    let kind = entry.kind;
    let task = tokio::task::spawn_blocking(move || cached_text(&path, kind));
    match tokio::time::timeout(CONVERT_TIMEOUT, task).await {
        Ok(Ok(Ok(text))) => Some(text),
        _ => None,
    }
}

/// 글로 바꾸는 것까지 마쳐 프롬프트에 쓸 형태로 만든다. `media_kinds` 는 엔진이 받는 자료 종류다.
pub async fn prepare(index: Index, media_kinds: &[Kind]) -> Prepared {
    let Index { folder, docs, mut skipped } = index;
    let mut prepared = Prepared {
        folder: folder.clone(),
        always_text: Vec::new(),
        always_media: Vec::new(),
        on_demand: Vec::new(),
        demoted: Vec::new(),
        skipped: Vec::new(),
        always_chars: 0,
        entries: Vec::new(),
    };
    // 한 번 한도를 넘으면 뒤의 문서도 싣지 않는다. 무엇이 실리는지 이름순으로 예측할 수 있어야 한다.
    let mut chars_full = false;
    let mut media_bytes = 0usize;
    for entry in docs {
        let text = match entry.kind {
            DocKind::Text | DocKind::Document => match convert(&folder, &entry).await {
                Some(text) => Some(text),
                None => {
                    skipped.push(Skipped { path: entry.path.clone(), reason: SkipReason::Broken });
                    continue;
                }
            },
            _ => None,
        };
        prepared.entries.push(entry.clone());
        let mut demote = None;
        let mut unreadable = false;
        match (&text, media_kind(entry.kind)) {
            (None, Some(kind)) if !media_kinds.contains(&kind) => {
                unreadable = true;
                demote = Some(DemoteReason::Engine);
            }
            (None, _) if entry.always => {
                let bytes = entry.bytes as usize;
                if prepared.always_media.len() >= ALWAYS_MEDIA_MAX || media_bytes + bytes > ALWAYS_MEDIA_BYTES {
                    demote = Some(DemoteReason::Media);
                } else {
                    media_bytes += bytes;
                    prepared.always_media.push(entry);
                    continue;
                }
            }
            (Some(text), _) if entry.always => {
                let length = text.0.chars().count();
                if chars_full || prepared.always_chars + length > ALWAYS_CHARS {
                    chars_full = true;
                    demote = Some(DemoteReason::Chars);
                } else {
                    prepared.always_chars += length;
                    prepared.always_text.push((entry.path.clone(), text.clone()));
                    continue;
                }
            }
            _ => {}
        }
        if let (true, Some(reason)) = (entry.always, demote) {
            prepared.demoted.push(Demoted { path: entry.path.clone(), reason });
        }
        prepared.on_demand.push(OnDemand {
            title: text.as_ref().and_then(|t| title_of(&t.0)),
            lines: text.as_ref().map(|t| line_count(&t.0)),
            truncated: text.as_ref().is_some_and(|t| t.1),
            unreadable_by_engine: unreadable,
            entry,
        });
    }
    skipped.sort_by(|a, b| a.path.cmp(&b.path));
    prepared.skipped = skipped;
    prepared
}

impl Prepared {
    pub fn summary(&self) -> Summary {
        let mut always: Vec<String> =
            self.always_text.iter().map(|(path, _)| path.clone()).chain(self.always_media.iter().map(|e| e.path.clone())).collect();
        always.sort();
        Summary {
            always,
            on_demand: self.on_demand.len(),
            always_chars: self.always_chars,
            demoted: self.demoted.clone(),
            skipped: self.skipped.iter().take(SKIPPED_SHOWN).cloned().collect(),
            skipped_more: self.skipped.len().saturating_sub(SKIPPED_SHOWN),
        }
    }

    /// 읽을 수 있는 문서를 경로로 찾는다(항상 참조와 필요 시 참조 모두).
    pub fn find(&self, path: &str) -> Option<&DocEntry> {
        self.entries.iter().find(|e| e.path == path)
    }

    /// 이 엔진이 받지 못하는 PDF·이미지인가
    pub fn unreadable(&self, path: &str) -> bool {
        self.on_demand.iter().any(|d| d.entry.path == path && d.unreadable_by_engine)
    }
}
