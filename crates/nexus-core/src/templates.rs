//! 하네스 템플릿: `templates/harness/*.toml`. 스택별 하네스 설정 묶음으로,
//! 파일을 추가하면 Studio 의 템플릿 목록에 바로 나타난다.

use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::config::HarnessConfig;

#[derive(Debug, Clone, Serialize)]
pub struct HarnessTemplate {
    /// 파일 이름(확장자 제외)
    pub id: String,
    pub name: String,
    pub description: String,
    pub stack: Option<String>,
    pub config: HarnessConfig,
    /// 원본 TOML. Studio 에서 그대로 보여 주고 복사할 수 있게 한다.
    pub source: String,
}

#[derive(Deserialize)]
struct Meta {
    name: String,
    description: String,
    #[serde(default)]
    stack: Option<String>,
}

#[derive(Deserialize)]
struct Header {
    template: Meta,
}

pub fn parse_template(id: &str, text: &str) -> Result<HarnessTemplate> {
    let header: Header = toml::from_str(text).context("[template] 머리말(name, description)이 필요합니다")?;
    let config = HarnessConfig::parse(text)?;
    Ok(HarnessTemplate {
        id: id.to_string(),
        name: header.template.name,
        description: header.template.description,
        stack: header.template.stack,
        config,
        source: text.to_string(),
    })
}

/// `<root>/templates/harness/*.toml` 을 모두 읽는다. 폴더가 없으면 빈 목록.
pub fn load_templates(root: &Path) -> Result<Vec<HarnessTemplate>> {
    let dir = root.join("templates").join("harness");
    let mut templates = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries {
            let path = entry?.path();
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                continue;
            }
            let id = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
            let text = std::fs::read_to_string(&path)?;
            templates.push(parse_template(&id, &text).with_context(|| format!("하네스 템플릿 오류: {id}.toml"))?);
        }
    }
    templates.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(templates)
}
