//! 하네스 생성기: 프로젝트의 스택을 감지하고, 스택 프리셋을 합쳐 `harness.toml` 을 만들어 낸다.
//! 프리셋은 `templates/harness/*.toml` 이므로 파일을 추가하면 지원 스택이 늘어난다.

use std::path::Path;

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use crate::config::HarnessConfig;
use crate::templates::HarnessTemplate;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// 탐색용: 커버리지 기준 없음
    Relaxed,
    /// 프리셋 그대로
    #[default]
    Standard,
    /// 무인 실행용: 커버리지 상향, 재시도 축소, 원격 반영과 CI 설정 변경 차단
    Strict,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GenerateRequest {
    /// 합칠 프리셋 id
    pub presets: Vec<String>,
    pub level: Level,
    /// 커버리지 기준을 직접 지정 (없으면 엄격도에 따른다)
    pub min_coverage: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Generated {
    pub config: HarnessConfig,
    pub toml: String,
    /// 사용자가 알아야 할 판단·제약
    pub notes: Vec<String>,
}

fn has(dir: &Path, name: &str) -> bool {
    dir.join(name).is_file()
}

/// 표식 파일로 프로젝트의 스택을 감지한다. 프리셋의 `stack` 값과 같은 이름을 돌려준다.
pub fn detect_stacks(dir: &Path) -> Vec<String> {
    if crate::folders::reject_unc(dir).is_err() {
        return Vec::new();
    }
    let mut stacks = Vec::new();
    // Tauri 앱은 프론트(package.json)와 Rust(src-tauri)를 함께 가진다. 둘을 따로 감지하지 않고 Tauri 하나로 본다.
    if has(&dir.join("src-tauri"), "tauri.conf.json") {
        return vec!["tauri".to_string()];
    }
    if has(dir, "package.json") {
        stacks.push(if has(dir, "tsconfig.json") { "typescript" } else { "javascript" });
    }
    if has(dir, "Cargo.toml") {
        stacks.push("rust");
    }
    if ["build.gradle", "build.gradle.kts", "pom.xml"].iter().any(|f| has(dir, f)) {
        stacks.push("java");
    }
    if ["pyproject.toml", "requirements.txt", "setup.py"].iter().any(|f| has(dir, f)) {
        stacks.push("python");
    }
    if has(dir, "go.mod") {
        stacks.push("go");
    }
    stacks.into_iter().map(String::from).collect()
}

fn merge_unique(into: &mut Vec<String>, from: &[String]) {
    for item in from {
        if !into.iter().any(|x| x.eq_ignore_ascii_case(item)) {
            into.push(item.clone());
        }
    }
}

pub fn generate(req: &GenerateRequest, presets: &[HarnessTemplate]) -> Result<Generated> {
    if req.presets.is_empty() {
        bail!("스택 프리셋을 하나 이상 고르세요");
    }
    let mut chosen = Vec::new();
    for id in &req.presets {
        match presets.iter().find(|p| &p.id == id) {
            Some(p) => chosen.push(p),
            None => bail!("프리셋 '{id}' 을(를) 찾을 수 없습니다"),
        }
    }

    let mut notes = Vec::new();
    let mut cfg = chosen[0].config.clone();
    for preset in &chosen[1..] {
        let other = &preset.config;
        cfg.sandbox.timeout_ms = cfg.sandbox.timeout_ms.max(other.sandbox.timeout_ms);
        merge_unique(&mut cfg.sandbox.allowed_commands, &other.sandbox.allowed_commands);
        cfg.sandbox.memory_mb = cfg.sandbox.memory_mb.max(other.sandbox.memory_mb);
        merge_unique(&mut cfg.guardrails.blocked_commands, &other.guardrails.blocked_commands);
        merge_unique(&mut cfg.guardrails.blocked_paths, &other.guardrails.blocked_paths);
        cfg.guardrails.scan_secrets |= other.guardrails.scan_secrets;
        for (lang, commands) in &other.hooks.post_edit {
            merge_unique(cfg.hooks.post_edit.entry(lang.clone()).or_default(), commands);
        }
        merge_unique(&mut cfg.hooks.pre_exit, &other.hooks.pre_exit);
        // 미리보기 서버는 하나만 띄운다: 먼저 고른 프리셋에 없을 때만 뒤 프리셋의 것을 쓴다.
        if cfg.preview.is_none() {
            cfg.preview = other.preview.clone();
        }
        cfg.exit_criteria.max_self_heal_retries =
            cfg.exit_criteria.max_self_heal_retries.min(other.exit_criteria.max_self_heal_retries);
        if cfg.exit_criteria.min_test_coverage.is_none() && other.exit_criteria.min_test_coverage.is_some() {
            cfg.exit_criteria.min_test_coverage = other.exit_criteria.min_test_coverage;
            cfg.exit_criteria.coverage_regex = other.exit_criteria.coverage_regex.clone();
        }
    }

    let images: Vec<&str> = chosen.iter().map(|p| p.config.sandbox.image.as_str()).collect();
    if images.iter().any(|i| *i != images[0]) {
        notes.push(format!(
            "프리셋마다 샌드박스 이미지가 달라 '{}' 을(를) 씁니다. 모든 스택의 도구가 든 이미지를 직접 만들어 image 에 지정하세요.",
            images[0]
        ));
    }
    if cfg.sandbox.runtime == crate::config::Runtime::Docker && cfg.sandbox.network == "none" {
        notes.push("샌드박스 네트워크가 차단돼 있어 컨테이너 안에서 패키지를 내려받을 수 없습니다. 의존성은 이미지나 작업 폴더에 미리 들어 있어야 합니다.".into());
    }

    let measurable: Vec<&str> =
        chosen.iter().filter(|p| p.config.exit_criteria.min_test_coverage.is_some()).map(|p| p.name.as_str()).collect();
    if measurable.len() > 1 {
        notes.push(format!(
            "커버리지는 한 가지 출력 형식만 읽을 수 있어 '{}' 기준으로 측정합니다.",
            measurable[0]
        ));
    }
    for preset in &chosen {
        if preset.config.exit_criteria.min_test_coverage.is_none() {
            notes.push(format!("'{}' 프리셋에는 커버리지 측정 명령이 없습니다.", preset.name));
        }
    }

    match req.level {
        Level::Relaxed => {
            cfg.exit_criteria.min_test_coverage = None;
            notes.push("기본 수준: 커버리지 기준 없이 검증 훅 통과만 요구합니다.".into());
        }
        Level::Standard => {}
        Level::Strict => {
            if let Some(v) = cfg.exit_criteria.min_test_coverage {
                cfg.exit_criteria.min_test_coverage = Some((v + 10.0).min(95.0));
            }
            cfg.exit_criteria.max_self_heal_retries = cfg.exit_criteria.max_self_heal_retries.min(2);
            merge_unique(&mut cfg.guardrails.blocked_commands, &["git push".to_string()]);
            merge_unique(&mut cfg.guardrails.blocked_paths, &[".github".to_string()]);
            notes.push("엄격 수준: 원격 반영(git push)과 CI 설정(.github) 변경을 막고 자가 수정을 2회로 줄였습니다.".into());
        }
    }

    if let Some(min) = req.min_coverage {
        if req.level == Level::Relaxed {
            notes.push("기본 수준에서는 커버리지 기준을 적용하지 않습니다.".into());
        } else if measurable.is_empty() {
            notes.push("커버리지를 측정하는 프리셋이 없어 지정한 기준을 적용하지 못했습니다.".into());
        } else {
            cfg.exit_criteria.min_test_coverage = Some(min.clamp(0.0, 100.0));
        }
    }

    let names: Vec<&str> = chosen.iter().map(|p| p.name.as_str()).collect();
    let header = format!(
        "# NexusForge 하네스 생성기가 만든 설정\n# 프리셋: {}\n# 수준: {}\n\n",
        names.join(" + "),
        match req.level {
            Level::Relaxed => "기본",
            Level::Standard => "표준",
            Level::Strict => "엄격",
        }
    );
    let toml = format!("{header}{}", toml::to_string_pretty(&cfg)?);
    Ok(Generated { config: cfg, toml, notes })
}

/// 생성한 설정을 `<dir>/harness.toml` 로 저장한다. 이미 있으면 `overwrite` 가 true 일 때만 덮어쓴다.
pub fn save(dir: &Path, toml_text: &str, overwrite: bool) -> Result<std::path::PathBuf> {
    HarnessConfig::parse(toml_text)?;
    crate::folders::reject_unc(dir)?;
    if !dir.is_dir() {
        bail!("폴더가 없습니다: {}", dir.display());
    }
    let path = dir.join("harness.toml");
    if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
        bail!("심볼릭 링크 harness.toml 에는 저장할 수 없습니다");
    }
    if path.exists() && !overwrite {
        bail!("이미 harness.toml 이 있습니다. 덮어쓰려면 덮어쓰기를 선택하세요.");
    }
    crate::fsutil::write_atomic(&path, toml_text.as_bytes())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::templates::parse_template;

    fn preset(id: &str, stack: &str, coverage: Option<f64>) -> HarnessTemplate {
        let cov = coverage.map(|c| format!("min_test_coverage = {c}\n")).unwrap_or_default();
        parse_template(
            id,
            &format!(
                r#"
[template]
name = "{id}"
description = "d"
stack = "{stack}"
[sandbox]
timeout_ms = 1000
allowed_commands = ["{id} run", "git status"]
[guardrails]
blocked_commands = ["rm -rf"]
blocked_paths = [".env"]
[hooks]
pre_exit = ["{id} test"]
[hooks.post_edit]
{stack} = ["{id} check {{file}}"]
[exit_criteria]
{cov}max_self_heal_retries = 3
"#
            ),
        )
        .unwrap()
    }

    fn req(presets: &[&str], level: Level) -> GenerateRequest {
        GenerateRequest { presets: presets.iter().map(|s| s.to_string()).collect(), level, min_coverage: None }
    }

    #[test]
    fn merges_presets_without_duplicates() {
        let presets = [preset("a", "javascript", Some(80.0)), preset("b", "rust", None)];
        let g = generate(&req(&["a", "b"], Level::Standard), &presets).unwrap();
        assert_eq!(g.config.sandbox.allowed_commands, ["a run", "git status", "b run"]);
        assert_eq!(g.config.hooks.pre_exit, ["a test", "b test"]);
        assert_eq!(g.config.hooks.post_edit.len(), 2);
        assert_eq!(g.config.exit_criteria.min_test_coverage, Some(80.0));
        assert!(g.notes.iter().any(|n| n.contains("'b' 프리셋에는 커버리지")));
    }

    #[test]
    fn levels_adjust_strictness() {
        let presets = [preset("a", "javascript", Some(80.0))];
        let relaxed = generate(&req(&["a"], Level::Relaxed), &presets).unwrap().config;
        assert_eq!(relaxed.exit_criteria.min_test_coverage, None);
        let strict = generate(&req(&["a"], Level::Strict), &presets).unwrap().config;
        assert_eq!(strict.exit_criteria.min_test_coverage, Some(90.0));
        assert_eq!(strict.exit_criteria.max_self_heal_retries, 2);
        assert!(strict.guardrails.blocked_commands.contains(&"git push".to_string()));
        assert!(strict.guardrails.blocked_paths.contains(&".github".to_string()));
    }

    #[test]
    fn generated_toml_round_trips() {
        let presets = [preset("a", "javascript", Some(80.0))];
        let g = generate(&req(&["a"], Level::Strict), &presets).unwrap();
        let parsed = HarnessConfig::parse(&g.toml).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap(), serde_json::to_value(&g.config).unwrap());
    }

    #[test]
    fn rejects_unknown_or_empty_presets() {
        assert!(generate(&req(&[], Level::Standard), &[]).is_err());
        assert!(generate(&req(&["zzz"], Level::Standard), &[]).is_err());
    }

    #[test]
    fn detects_stacks_and_refuses_silent_overwrite() {
        let dir = std::env::temp_dir().join(format!("nexusforge-gen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("package.json"), "{}").unwrap();
        std::fs::write(dir.join("tsconfig.json"), "{}").unwrap();
        std::fs::write(dir.join("Cargo.toml"), "").unwrap();
        assert_eq!(detect_stacks(&dir), ["typescript", "rust"]);
        std::fs::write(dir.join("go.mod"), "module x\n").unwrap();
        assert_eq!(detect_stacks(&dir), ["typescript", "rust", "go"]);
        // Tauri 앱은 프론트와 Rust 를 함께 가지므로 Tauri 하나로 본다.
        std::fs::create_dir_all(dir.join("src-tauri")).unwrap();
        std::fs::write(dir.join("src-tauri/tauri.conf.json"), "{}").unwrap();
        assert_eq!(detect_stacks(&dir), ["tauri"]);
        std::fs::remove_dir_all(dir.join("src-tauri")).unwrap();
        std::fs::remove_file(dir.join("go.mod")).unwrap();

        let text = "[sandbox]\ntimeout_ms = 1\n";
        save(&dir, text, false).unwrap();
        assert!(save(&dir, text, false).is_err());
        assert!(save(&dir, text, true).is_ok());
        assert!(save(&dir, "not = [toml", true).is_err());
    }
}
