//! 프로젝트 브리프 템플릿: `templates/brief/<종류>/*.md`.
//!
//! 사용자가 PRD, design stack, 아키텍처, 코딩 컨벤션을 처음부터 쓰지 않도록 업종·아키텍처·언어별
//! 초안을 파일로 둔다. Studio 는 고른 템플릿의 같은 항목을 이어 붙여 초안을 만들고, 사용자가 고친
//! 결과를 SOP 의 목표나 대화의 프로젝트 브리프로 넘긴다. 파일을 추가하면 목록에 바로 나타난다.

use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

/// 실행에 넘길 수 있는 브리프의 최대 길이(문자). 프롬프트에 항상 실리므로 한도를 둔다.
pub const BRIEF_LIMIT: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BriefKind {
    Industry,
    Architecture,
    Language,
}

impl BriefKind {
    const ALL: [(BriefKind, &'static str); 3] =
        [(BriefKind::Industry, "industry"), (BriefKind::Architecture, "architecture"), (BriefKind::Language, "language")];
}

/// 템플릿이 채우는 항목. 없는 항목은 빈 문자열이다.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BriefSections {
    pub prd: String,
    pub stack: String,
    pub architecture: String,
    pub convention: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BriefTemplate {
    /// 파일 이름(확장자 제외)
    pub id: String,
    pub kind: BriefKind,
    pub name: String,
    pub description: String,
    /// 한 줄 요약 칸에 넣어 줄 예시
    pub summary: Option<String>,
    /// 함께 적용하면 맞는 하네스 프리셋(`templates/harness/<id>.toml`)
    pub harness: Option<String>,
    pub sections: BriefSections,
}

#[derive(Deserialize)]
struct FrontMatter {
    name: String,
    description: String,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    harness: Option<String>,
}

/// `## 제목` 을 항목으로 바꾼다. 모르는 제목은 오타일 수 있으므로 오류로 본다.
fn section_of<'a>(sections: &'a mut BriefSections, heading: &str) -> Option<&'a mut String> {
    match heading.trim().to_lowercase().as_str() {
        "prd" => Some(&mut sections.prd),
        "design stack" => Some(&mut sections.stack),
        "architecture" => Some(&mut sections.architecture),
        "coding convention" => Some(&mut sections.convention),
        _ => None,
    }
}

pub fn parse_brief(id: &str, kind: BriefKind, text: &str) -> Result<BriefTemplate> {
    let text = text.trim_start_matches('\u{feff}');
    let rest = text.strip_prefix("---").ok_or_else(|| anyhow!("'---' 머리말로 시작해야 합니다"))?;
    let end = rest.find("\n---").ok_or_else(|| anyhow!("머리말이 닫히지 않았습니다"))?;
    let fm: FrontMatter = serde_yaml_ng::from_str(&rest[..end]).context("머리말(name, description)이 필요합니다")?;

    let mut sections = BriefSections::default();
    let mut current: Option<String> = None;
    let mut buffer: Vec<&str> = Vec::new();
    let flush = |heading: Option<String>, lines: &mut Vec<&str>, sections: &mut BriefSections| -> Result<()> {
        let body = lines.join("\n").trim().to_string();
        lines.clear();
        match heading {
            Some(heading) => {
                let slot = section_of(sections, &heading).ok_or_else(|| {
                    anyhow!("알 수 없는 항목 '## {heading}'. 쓸 수 있는 항목: PRD, Design stack, Architecture, Coding convention")
                })?;
                if !slot.is_empty() {
                    bail!("항목 '## {heading}' 이(가) 두 번 나옵니다");
                }
                *slot = body;
            }
            None if !body.is_empty() => bail!("첫 '## 항목' 앞에 내용이 있습니다"),
            None => {}
        }
        Ok(())
    };
    for line in rest[end + 4..].lines() {
        match line.strip_prefix("## ") {
            Some(heading) => {
                flush(current.take(), &mut buffer, &mut sections)?;
                current = Some(heading.to_string());
            }
            None => buffer.push(line),
        }
    }
    flush(current, &mut buffer, &mut sections)?;
    if sections == BriefSections::default() {
        bail!("채우는 항목이 하나도 없습니다");
    }
    Ok(BriefTemplate {
        id: id.to_string(),
        kind,
        name: fm.name,
        description: fm.description,
        summary: fm.summary.filter(|s| !s.trim().is_empty()),
        harness: fm.harness.filter(|s| !s.trim().is_empty()),
        sections,
    })
}

/// `<root>/templates/brief/{industry,architecture,language}/*.md` 를 모두 읽는다. 폴더가 없으면 빈 목록.
pub fn load_briefs(root: &Path) -> Result<Vec<BriefTemplate>> {
    let mut templates = Vec::new();
    for (kind, folder) in BriefKind::ALL {
        let dir = root.join("templates").join("brief").join(folder);
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut found = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let id = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
            let text = std::fs::read_to_string(&path)?;
            found.push(parse_brief(&id, kind, &text).with_context(|| format!("브리프 템플릿 오류: {folder}/{id}.md"))?);
        }
        found.sort_by(|a, b| a.id.cmp(&b.id));
        templates.extend(found);
    }
    Ok(templates)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "---\nname: 예시\ndescription: 설명\nharness: node\n---\n\n## PRD\n- 사용자\n\n### 범위 밖\n- 결제\n\n## Coding convention\n- camelCase\n";

    #[test]
    fn parses_front_matter_and_known_sections() {
        let t = parse_brief("sample", BriefKind::Language, SAMPLE).unwrap();
        assert_eq!((t.name.as_str(), t.harness.as_deref(), t.summary), ("예시", Some("node"), None));
        assert_eq!(t.sections.prd, "- 사용자\n\n### 범위 밖\n- 결제");
        assert_eq!(t.sections.convention, "- camelCase");
        assert!(t.sections.stack.is_empty() && t.sections.architecture.is_empty());
    }

    #[test]
    fn rejects_unknown_duplicate_and_empty_templates() {
        let unknown = SAMPLE.replace("## Coding convention", "## Conventions");
        assert!(parse_brief("x", BriefKind::Industry, &unknown).unwrap_err().to_string().contains("알 수 없는 항목"));
        let twice = format!("{SAMPLE}\n## PRD\n- again\n");
        assert!(parse_brief("x", BriefKind::Industry, &twice).unwrap_err().to_string().contains("두 번"));
        assert!(parse_brief("x", BriefKind::Industry, "---\nname: a\ndescription: b\n---\n").is_err());
        assert!(parse_brief("x", BriefKind::Industry, "## PRD\n- x\n").is_err());
    }
}
