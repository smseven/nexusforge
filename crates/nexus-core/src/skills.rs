//! SKILL.md 레지스트리. 목록에는 메타데이터만 싣고, 본문은 단계가 요구할 때만 꺼낸다(동적 로딩).
//!
//! 스킬 폴더의 `references/` 에는 규칙 전문 같은 긴 정본 문서를 둔다. 본문(`SKILL.md`)은 짧게 두고,
//! 에이전트가 필요할 때 `skill` 동작에 `file` 을 붙여 하네스에게 읽어 달라고 한다(점진적 공개).
//!
//! 레지스트리는 실행 설정 스냅샷(`run.json`)에 통째로 남는다. 실행 도중이나 서버를 다시 시작한 뒤에 스킬 파일을
//! 고쳐도 그 실행에는 시작할 때의 스킬이 쓰인다.

use std::path::Path;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};

/// 스킬 하나의 참조 파일 수 한도와 파일 하나의 크기 한도(바이트)
pub const MAX_FILES: usize = 20;
pub const MAX_FILE_BYTES: u64 = 200_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillMeta {
    pub name: String,
    pub description: String,
    pub stack: Option<String>,
    /// 본문 길이로 어림한 토큰 수
    pub tokens: usize,
    /// `references/` 의 파일 이름. 내용은 에이전트가 요청할 때만 프롬프트에 실린다.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

/// 스킬의 참조 파일 하나
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillFile {
    pub name: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skill {
    pub meta: SkillMeta,
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<SkillFile>,
}

impl Skill {
    pub fn reference(&self, name: &str) -> Option<&SkillFile> {
        let name = name.trim().trim_start_matches("references/");
        self.references.iter().find(|f| f.name == name)
    }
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
    Ok(Skill {
        meta: SkillMeta { name: fm.name, description: fm.description, stack: fm.stack, tokens, files: Vec::new() },
        body,
        references: Vec::new(),
    })
}

/// `references/` 의 글 파일(.md, .txt)을 이름순으로 읽는다. 하위 폴더, 링크, 큰 파일, UTF-8 이 아닌 파일은 건너뛴다.
fn load_references(dir: &Path) -> Result<Vec<SkillFile>> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Ok(Vec::new()) };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let text_like = name.ends_with(".md") || name.ends_with(".txt");
        if !kind.is_file() || !text_like || name.starts_with('.') {
            continue;
        }
        if entry.metadata()?.len() > MAX_FILE_BYTES {
            continue;
        }
        let Ok(text) = String::from_utf8(std::fs::read(entry.path())?) else { continue };
        files.push(SkillFile { name, text: text.trim_start_matches('\u{feff}').to_string() });
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files.truncate(MAX_FILES);
    Ok(files)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SkillRegistry {
    skills: Vec<Skill>,
}

impl SkillRegistry {
    /// `<root>/skills/<이름>/SKILL.md` 와 그 옆의 `references/` 를 모두 읽는다. 폴더가 없으면 빈 레지스트리.
    pub fn load(root: &Path) -> Result<Self> {
        let dir = root.join("skills");
        let mut skills = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries {
                let folder = entry?.path();
                let file = folder.join("SKILL.md");
                if file.is_file() {
                    let mut skill = parse_skill(&std::fs::read_to_string(&file)?)
                        .map_err(|e| anyhow!("{}: {e}", file.display()))?;
                    skill.references = load_references(&folder.join("references"))?;
                    skill.meta.files = skill.references.iter().map(|f| f.name.clone()).collect();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_reference_files_next_to_the_skill() {
        let root = std::env::temp_dir().join(format!("nexus-skills-{}", uuid::Uuid::new_v4().simple()));
        let folder = root.join("skills").join("demo");
        std::fs::create_dir_all(folder.join("references").join("nested")).unwrap();
        std::fs::write(folder.join("SKILL.md"), "---\nname: demo\ndescription: d\n---\n본문").unwrap();
        std::fs::write(folder.join("references").join("rules.md"), "\u{feff}# 규칙 전문").unwrap();
        std::fs::write(folder.join("references").join("a.txt"), "메모").unwrap();
        std::fs::write(folder.join("references").join("image.png"), [0u8, 1, 2]).unwrap();
        std::fs::write(folder.join("references").join("big.md"), "x".repeat(MAX_FILE_BYTES as usize + 1)).unwrap();
        std::fs::write(folder.join("references").join("nested").join("deep.md"), "안 읽음").unwrap();

        let registry = SkillRegistry::load(&root).unwrap();
        let skill = registry.get("demo").unwrap();
        assert_eq!(skill.meta.files, ["a.txt", "rules.md"]);
        assert_eq!(skill.reference("references/rules.md").unwrap().text, "# 규칙 전문");
        assert!(skill.reference("../SKILL.md").is_none());

        // 스냅샷에 남겼다 되읽어도 같다.
        let json = serde_json::to_string(&registry).unwrap();
        let back: SkillRegistry = serde_json::from_str(&json).unwrap();
        assert_eq!(back.get("demo").unwrap().reference("rules.md").unwrap().text, "# 규칙 전문");
        let _ = std::fs::remove_dir_all(&root);
    }
}
