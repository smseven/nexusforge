//! 프로젝트 브리프를 프로젝트 폴더의 `.nexus-brief.md` 로 저장하고 불러온다. 저장소와 함께 다니므로
//! 브라우저나 PC 가 바뀌어도 같은 브리프로 시작할 수 있다. 사람이 프로젝트 설정 화면에서 요청했을 때만 읽고 쓴다.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::brief::BRIEF_LIMIT;

pub const FILE: &str = ".nexus-brief.md";
/// 읽을 파일의 최대 크기(바이트). 한글 한 글자는 3바이트다.
const FILE_LIMIT: u64 = (BRIEF_LIMIT * 4) as u64;

const HEADINGS: [(&str, &str); 4] =
    [("prd", "PRD"), ("stack", "Design stack"), ("architecture", "Architecture"), ("convention", "Coding convention")];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefFile {
    pub summary: String,
    /// 항목 id(prd, stack, architecture, convention) → 내용
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
    /// 고른 템플릿: 종류(industry, architecture, language) → 템플릿 id
    #[serde(default)]
    pub picks: BTreeMap<String, String>,
}

fn is_word(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn render(brief: &BriefFile) -> String {
    let mut out = String::new();
    let picks: Vec<(&String, &String)> = brief.picks.iter().filter(|(k, v)| is_word(k) && is_word(v)).collect();
    if !picks.is_empty() {
        out.push_str("---\n");
        for (kind, id) in picks {
            out.push_str(&format!("{kind}: {id}\n"));
        }
        out.push_str("---\n\n");
    }
    out.push_str(&format!("# {}\n", brief.summary.split_whitespace().collect::<Vec<_>>().join(" ")));
    for (id, heading) in HEADINGS {
        if let Some(body) = brief.fields.get(id).map(|b| b.trim()).filter(|b| !b.is_empty()) {
            out.push_str(&format!("\n## {heading}\n\n{}\n", body.replace("\r\n", "\n")));
        }
    }
    out
}

/// 파일을 읽는다. 사람이 직접 고쳤을 수 있으므로 너그럽게 읽는다: 모르는 `##` 제목은 앞 항목의 내용으로 둔다.
pub fn parse(text: &str) -> BriefFile {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut brief = BriefFile::default();
    let mut body = text.as_str();
    if let Some((head, rest)) = text.strip_prefix("---\n").and_then(|t| t.split_once("\n---\n")) {
        for (kind, id) in head.lines().filter_map(|l| l.split_once(':')) {
            if is_word(kind.trim()) && is_word(id.trim()) {
                brief.picks.insert(kind.trim().into(), id.trim().into());
            }
        }
        body = rest;
    }
    let mut current: Option<&str> = None;
    for line in body.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            if let Some((id, _)) = HEADINGS.iter().find(|(_, h)| h.eq_ignore_ascii_case(heading.trim())) {
                current = Some(id);
                continue;
            }
        }
        match current {
            None => {
                if brief.summary.is_empty() {
                    brief.summary = line.strip_prefix("# ").unwrap_or(line).trim().into();
                }
            }
            Some(id) => {
                let field = brief.fields.entry(id.to_string()).or_default();
                field.push_str(line);
                field.push('\n');
            }
        }
    }
    brief.fields.retain(|_, v| {
        *v = v.trim().to_string();
        !v.is_empty()
    });
    brief
}

/// 프로젝트 폴더에서 브리프 파일의 경로를 얻는다. 링크면 거부한다(폴더 밖을 가리킬 수 있다).
fn locate(folder: &Path) -> Result<PathBuf> {
    crate::folders::reject_unc(folder)?;
    if !folder.is_absolute() || !folder.is_dir() {
        bail!("폴더를 찾을 수 없습니다: {}", folder.display());
    }
    let path = folder.join(FILE);
    if std::fs::symlink_metadata(&path).is_ok_and(|m| !m.is_file()) {
        bail!("{FILE} 이(가) 일반 파일이 아닙니다");
    }
    Ok(path)
}

/// 폴더의 브리프 파일을 읽는다. 없으면 None.
pub fn load(folder: &Path) -> Result<Option<BriefFile>> {
    let path = locate(folder)?;
    let Ok(meta) = std::fs::metadata(&path) else { return Ok(None) };
    if meta.len() > FILE_LIMIT {
        bail!("{FILE} 이(가) 너무 큽니다");
    }
    let text = std::fs::read_to_string(&path).with_context(|| format!("{FILE} 을(를) 읽지 못했습니다"))?;
    Ok(Some(parse(&text)))
}

/// 저장한 결과
#[derive(Debug, PartialEq, Eq)]
pub enum Saved {
    Done(PathBuf),
    /// 내용이 다른 파일이 이미 있다. 사람이 덮어쓰겠다고 해야 저장한다.
    Exists,
}

pub fn save(folder: &Path, brief: &BriefFile, overwrite: bool) -> Result<Saved> {
    let path = locate(folder)?;
    let text = render(brief);
    if text.chars().count() > BRIEF_LIMIT + 1_000 {
        bail!("프로젝트 브리프가 너무 깁니다. {BRIEF_LIMIT}자 이하로 줄이세요");
    }
    if !overwrite && path.exists() {
        let old = std::fs::read_to_string(&path).map(|old| old.replace("\r\n", "\n")).unwrap_or_default();
        if old != text {
            return Ok(Saved::Exists);
        }
    }
    crate::fsutil::write_atomic(&path, text.as_bytes())?;
    Ok(Saved::Done(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> BriefFile {
        BriefFile {
            summary: "동네 빵집 주문 MVP".into(),
            fields: [("prd", "### 인수 조건\n- AC-1: 담는다\n\n## 내 메모\n본문"), ("stack", "Node.js")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into(),
            picks: [("industry".to_string(), "commerce".to_string())].into(),
        }
    }

    #[test]
    fn a_saved_brief_reads_back_the_same_and_keeps_unknown_headings_in_place() {
        assert_eq!(parse(&render(&sample())), sample());
        assert_eq!(parse(&render(&sample()).replace('\n', "\r\n")), sample());
        assert_eq!(parse("요약만\n"), BriefFile { summary: "요약만".into(), ..Default::default() });
    }

    #[test]
    fn an_existing_file_is_replaced_only_when_asked() {
        let dir = std::env::temp_dir().join(format!("nexus-brief-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join(FILE));
        assert_eq!(load(&dir).unwrap(), None);
        assert!(matches!(save(&dir, &sample(), false).unwrap(), Saved::Done(_)));
        assert!(matches!(save(&dir, &sample(), false).unwrap(), Saved::Done(_)), "같은 내용이면 묻지 않는다");
        let other = BriefFile { summary: "다른 것".into(), ..Default::default() };
        assert_eq!(save(&dir, &other, false).unwrap(), Saved::Exists);
        assert_eq!(load(&dir).unwrap(), Some(sample()));
        assert!(matches!(save(&dir, &other, true).unwrap(), Saved::Done(_)));
        assert_eq!(load(&dir).unwrap(), Some(other));
        assert!(load(Path::new("relative")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
