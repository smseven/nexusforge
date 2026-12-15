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

/// AI 초안 작성의 입력: 한 줄 요약과, 지금 칸에 있는 내용.
/// `keep` 은 사용자가 직접 고친 항목으로, 엔진은 그 내용을 따르고 다시 쓰지 않는다.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DraftInput {
    pub summary: String,
    #[serde(default)]
    pub prd: String,
    #[serde(default)]
    pub stack: String,
    #[serde(default)]
    pub architecture: String,
    #[serde(default)]
    pub convention: String,
    #[serde(default)]
    pub keep: Vec<String>,
}

/// 고를 수 있는 하네스 프리셋 하나(id 와 설명)
pub struct PresetChoice {
    pub id: String,
    pub description: String,
}

/// AI 초안: 네 항목과, 엔진이 고른 하네스 프리셋(목록에 있는 id 만)
#[derive(Debug, Clone, Serialize)]
pub struct Draft {
    pub sections: BriefSections,
    pub harness: Option<String>,
}

const FIELD_NAMES: [&str; 4] = ["prd", "stack", "architecture", "convention"];

impl DraftInput {
    fn field(&self, name: &str) -> &str {
        match name {
            "prd" => &self.prd,
            "stack" => &self.stack,
            "architecture" => &self.architecture,
            _ => &self.convention,
        }
    }
}

fn draft_prompt(input: &DraftInput, presets: &[PresetChoice]) -> String {
    let mut current = String::new();
    for name in FIELD_NAMES {
        let text = input.field(name).trim();
        if text.is_empty() {
            continue;
        }
        let role = if input.keep.iter().any(|k| k == name) {
            "WRITTEN BY THE USER: keep it as it is (return it unchanged) and make the other sections agree with it"
        } else {
            "a template draft: use what fits, rewrite or drop the rest"
        };
        current.push_str(&format!("### {name} ({role})\n{text}\n\n"));
    }
    let presets: Vec<String> = presets.iter().map(|p| format!("- {}: {}", p.id, p.description)).collect();
    format!(
        r##"You help a user plan a software project. Read the one-line summary below, work out what they are trying to build, for whom and why, and write the project brief that a team of coding agents will follow.

## One-line summary
{summary}

## What is already in the form
{current}
## Write these four sections
- prd: who uses it and why, the core features (only what the summary implies; keep the MVP small), rules that must hold, what is out of scope, and acceptance criteria. Number every acceptance criterion with an ID at the start of the line: "- AC-1: ...", "- AC-2: ...". Each one must be checkable by an automated test.
- stack: language, framework, storage, test tools, and what must NOT be used. Prefer the simplest stack that fits.
- architecture: layers and dependency direction, data model, API or module contracts, file layout.
- convention: naming, error handling, how tests are written (test names include the acceptance criterion ID), forbidden practices.

Rules:
- Write in the same language as the summary. Use Markdown bullets; use ### for sub-headings, never # or ## headings.
- Be concrete and short: the four sections together must stay under 12000 characters.
- Do not invent business facts the summary does not imply; state assumptions as assumptions.
- Pick the harness preset that matches the stack from this list, or null if none fits:
{presets}

Reply with exactly one JSON object and nothing else:
{{"prd":"...","stack":"...","architecture":"...","convention":"...","harness":"preset id or null"}}"##,
        summary = input.summary.trim(),
        current = if current.is_empty() { "(empty)\n".to_string() } else { current },
        presets = if presets.is_empty() { "(none)".to_string() } else { presets.join("\n") },
    )
}

/// 항목 안의 `#`·`##` 제목을 `###` 로 내린다. 브리프를 조립할 때 항목 제목(`## PRD`)과 섞이지 않게 한다.
fn demote_headings(text: &str) -> String {
    text.trim()
        .lines()
        .map(|line| {
            let hashes = line.chars().take_while(|c| *c == '#').count();
            if (1..=2).contains(&hashes) && line[hashes..].starts_with(' ') {
                format!("###{}", &line[hashes..])
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Deserialize)]
struct DraftReply {
    #[serde(default)]
    prd: String,
    #[serde(default)]
    stack: String,
    #[serde(default)]
    architecture: String,
    #[serde(default)]
    convention: String,
    #[serde(default)]
    harness: Option<String>,
}

/// 엔진 답에서 초안을 읽는다. 사용자가 고친 항목은 엔진의 답과 상관없이 사용자의 글을 그대로 쓴다.
pub fn parse_draft(answer: &str, input: &DraftInput, presets: &[PresetChoice]) -> Result<Draft> {
    let start = answer.find('{').ok_or_else(|| anyhow!("엔진 답에서 JSON 을 찾지 못했습니다"))?;
    let end = answer.rfind('}').filter(|e| *e > start).ok_or_else(|| anyhow!("엔진 답에서 JSON 을 찾지 못했습니다"))?;
    let reply: DraftReply = serde_json::from_str(&answer[start..=end]).context("엔진 답의 형식이 맞지 않습니다")?;
    let pick = |name: &str, drafted: String| -> String {
        if input.keep.iter().any(|k| k == name) {
            input.field(name).to_string()
        } else {
            demote_headings(&drafted)
        }
    };
    // 엔진이 인수 조건에 ID 를 빠뜨렸으면 붙인다. 사용자가 쓴 PRD 는 그대로 둔다.
    let prd = if input.keep.iter().any(|k| k == "prd") {
        input.prd.clone()
    } else {
        crate::requirements::number_requirements(&demote_headings(&reply.prd)).0
    };
    let sections = BriefSections {
        prd,
        stack: pick("stack", reply.stack),
        architecture: pick("architecture", reply.architecture),
        convention: pick("convention", reply.convention),
    };
    if [&sections.prd, &sections.stack, &sections.architecture, &sections.convention].iter().any(|s| s.trim().is_empty()) {
        bail!("엔진이 네 항목을 모두 채우지 않았습니다. 다시 시도하세요");
    }
    let total = input.summary.chars().count()
        + [&sections.prd, &sections.stack, &sections.architecture, &sections.convention].iter().map(|s| s.chars().count()).sum::<usize>();
    if total > BRIEF_LIMIT {
        bail!("엔진이 쓴 초안이 너무 깁니다({total}자 / {BRIEF_LIMIT}자). 다시 시도하세요");
    }
    let harness = reply.harness.map(|h| h.trim().to_string()).filter(|h| presets.iter().any(|p| &p.id == h));
    Ok(Draft { sections, harness })
}

/// 한 줄 요약을 읽고 PRD·스택·아키텍처·코딩 규칙 초안을 엔진에게 받는다. 엔진에는 도구가 없고, 파일을 쓰지 않는다.
pub async fn draft(model: &dyn crate::engines::ChatModel, input: &DraftInput, presets: &[PresetChoice]) -> Result<Draft> {
    if input.summary.trim().is_empty() {
        bail!("한 줄 요약을 먼저 적으세요");
    }
    let answer = model.complete(&draft_prompt(input, presets)).await?;
    parse_draft(&answer, input, presets)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn presets() -> Vec<PresetChoice> {
        vec![PresetChoice { id: "node".into(), description: "Node".into() }]
    }

    #[test]
    fn draft_keeps_user_sections_demotes_headings_and_checks_the_preset() {
        let input = DraftInput { summary: "할 일 앱".into(), convention: "- 내가 쓴 규칙".into(), keep: vec!["convention".into()], ..Default::default() };
        let prompt = draft_prompt(&input, &presets());
        assert!(prompt.contains("할 일 앱") && prompt.contains("WRITTEN BY THE USER") && prompt.contains("AC-1") && prompt.contains("- node: Node"));
        let answer = "초안입니다\n{\"prd\":\"## 기능\\n- AC-1: 추가\",\"stack\":\"- Node\",\"architecture\":\"# 구조\\n- 단일 모듈\",\"convention\":\"- 엔진이 바꾼 규칙\",\"harness\":\"node\"}";
        let draft = parse_draft(answer, &input, &presets()).unwrap();
        assert_eq!(draft.sections.prd, "### 기능\n- AC-1: 추가");
        assert_eq!(draft.sections.architecture, "### 구조\n- 단일 모듈");
        assert_eq!(draft.sections.convention, "- 내가 쓴 규칙", "사용자가 고친 항목은 엔진이 바꾸지 못한다");
        assert_eq!(draft.harness.as_deref(), Some("node"));
        let unknown = answer.replace("\"node\"", "\"bash\"");
        assert_eq!(parse_draft(&unknown, &input, &presets()).unwrap().harness, None, "목록에 없는 프리셋은 버린다");
    }

    #[test]
    fn draft_numbers_acceptance_criteria_the_engine_left_without_ids() {
        let input = DraftInput { summary: "할 일 앱".into(), ..Default::default() };
        let answer = "{\"prd\":\"## 인수 조건\\n- 추가된다\\n- AC-3: 지워진다\",\"stack\":\"x\",\"architecture\":\"x\",\"convention\":\"x\"}";
        assert_eq!(parse_draft(answer, &input, &[]).unwrap().sections.prd, "### 인수 조건\n- AC-4: 추가된다\n- AC-3: 지워진다");
        let kept = DraftInput { prd: "## 인수 조건\n- 내 항목".into(), keep: vec!["prd".into()], ..input };
        assert_eq!(parse_draft(answer, &kept, &[]).unwrap().sections.prd, "## 인수 조건\n- 내 항목", "사용자가 쓴 PRD 는 번호도 붙이지 않는다");
    }

    #[test]
    fn draft_rejects_missing_or_oversized_sections() {
        let input = DraftInput { summary: "앱".into(), ..Default::default() };
        assert!(parse_draft("{\"prd\":\"x\",\"stack\":\"\",\"architecture\":\"x\",\"convention\":\"x\"}", &input, &[]).is_err());
        let long = "x".repeat(BRIEF_LIMIT);
        let answer = format!("{{\"prd\":\"{long}\",\"stack\":\"x\",\"architecture\":\"x\",\"convention\":\"x\"}}");
        assert!(parse_draft(&answer, &input, &[]).unwrap_err().to_string().contains("너무 깁니다"));
        assert!(parse_draft("답 없음", &input, &[]).is_err());
    }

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
