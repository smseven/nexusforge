//! SKILL.md 레지스트리. 목록에는 메타데이터만 싣고, 본문은 단계가 요구할 때만 꺼낸다(동적 로딩).

use std::path::Path;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize)]
pub struct SkillMeta {
    pub name: String,
    pub description: String,
    pub stack: Option<String>,
    /// 본문 길이로 어림한 토큰 수
    pub tokens: usize,
}

#[derive(Debug, Clone)]
pub struct Skill {
    pub meta: SkillMeta,
    pub body: String,
}

#[derive(Deserialize)]
struct FrontMatter {
    name: String,
    description: String,
    #[serde(default)]
    stack: Option<String>,
}

pub fn parse_skill(text: &str) -> Result<Skill> {
    let text = text.trim_start_matches('\u{feff}');
    let rest = text.strip_prefix("---").ok_or_else(|| anyhow!("SKILL.md 는 '---' 머리말로 시작해야 합니다"))?;
    let end = rest.find("\n---").ok_or_else(|| anyhow!("SKILL.md 머리말이 닫히지 않았습니다"))?;
    let fm: FrontMatter = serde_yaml_ng::from_str(&rest[..end])?;
    let body = rest[end + 4..].trim().to_string();
    let tokens = body.chars().count() / 3;
    Ok(Skill { meta: SkillMeta { name: fm.name, description: fm.description, stack: fm.stack, tokens }, body })
}

#[derive(Debug, Clone, Default)]
pub struct SkillRegistry {
    skills: Vec<Skill>,
}

impl SkillRegistry {
    /// `<root>/skills/<이름>/SKILL.md` 를 모두 읽는다. 폴더가 없으면 빈 레지스트리.
    pub fn load(root: &Path) -> Result<Self> {
        let dir = root.join("skills");
        let mut skills = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries {
                let file = entry?.path().join("SKILL.md");
                if file.is_file() {
                    let skill = parse_skill(&std::fs::read_to_string(&file)?)
                        .map_err(|e| anyhow!("{}: {e}", file.display()))?;
                    skills.push(skill);
                }
            }
        }
        skills.sort_by(|a, b| a.meta.name.cmp(&b.meta.name));
        Ok(Self { skills })
    }

    pub fn meta(&self) -> Vec<SkillMeta> {
        self.skills.iter().map(|s| s.meta.clone()).collect()
    }

    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.skills.iter().find(|s| s.meta.name == name)
    }
}
