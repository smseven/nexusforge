//! 원격 접속 설정(`<NEXUS_ROOT>/remote.toml`). 화면에서 고치지 않고 운영자가 파일로 관리한다.
//! 서버를 시작할 때 한 번 읽는다(`load`). 프로젝트 목록만은 요청마다 다시 읽어(`projects`), 추가하면 재시작 없이 보인다.
//! `public_url` 의 모양은 여기서 보지 않는다. 원격 창구를 열 때 `authgate::Config::validate` 가 검사한다.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use crate::config::HarnessConfig;

/// 콘텐츠 루트 안의 설정 파일 이름
pub const FILE: &str = "remote.toml";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteConfig {
    #[serde(default)]
    pub enabled: bool,
    /// 앞단(프록시)이 내주는 주소. 끝에 / 없음
    #[serde(default)]
    pub public_url: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default = "default_bind")]
    pub bind: String,
    /// true 일 때만 X-Forwarded-For 의 마지막 값을 접속 주소로 본다
    #[serde(default)]
    pub trusted_proxy: bool,
    /// 원격으로 시작해 진행 중인 실행(대화 포함)의 최대 수
    #[serde(default = "default_max_active_runs")]
    pub max_active_runs: usize,
    /// 계정 하나가 원격으로 시작해 지우지 않고 남겨 둔 실행(대화 포함)의 최대 수. 닿으면 그 계정의 새 실행 시작을
    /// 거절한다. 이미 있는 실행을 이어 가는 것은 막지 않는다. 소유자가 Studio 에서 지난 실행을 지우면 자리가 난다.
    #[serde(default = "default_max_stored_runs")]
    pub max_stored_runs: usize,
    /// 하네스가 호스트에서 명령을 실행하는(`runtime = "host"`) 실행을 원격으로 시작·지시·재작업할 수 있는지.
    /// 기본은 false 다. 호스트 실행이면 원격 팀원의 지시가 이 PC 에서 그대로 실행된다.
    #[serde(default)]
    pub allow_host_runtime: bool,
    #[serde(default, rename = "project")]
    pub projects: Vec<Project>,
}

/// 원격에서 고를 수 있는 프로젝트 하나. 이 PC 의 경로는 이 파일로만 정한다.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub repo_path: PathBuf,
    /// `templates/harness/<id>.toml` 의 하네스 프리셋 id. 없으면 루트의 harness.toml
    #[serde(default)]
    pub preset: Option<String>,
    /// 결과 브랜치를 올릴 git remote 이름. 없으면 이 프로젝트는 올리기를 쓸 수 없다
    #[serde(default)]
    pub push_remote: Option<String>,
}

fn default_port() -> u16 {
    4788
}

fn default_bind() -> String {
    "127.0.0.1".into()
}

fn default_max_active_runs() -> usize {
    3
}

fn default_max_stored_runs() -> usize {
    50
}

/// `<root>/remote.toml` 을 읽고 검사한다. 파일이 없으면 None.
pub fn load(root: &Path) -> Result<Option<RemoteConfig>> {
    let path = root.join(FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path)?;
    let config: RemoteConfig = toml::from_str(&text).with_context(|| format!("{FILE} 오류: {}", path.display()))?;
    let mut seen = HashSet::new();
    for project in &config.projects {
        project.validate(root).with_context(|| format!("{FILE} 오류: {}", path.display()))?;
        if !seen.insert(project.id.as_str()) {
            bail!("{FILE} 의 프로젝트 id '{}' 가 겹칩니다", project.id);
        }
    }
    Ok(Some(config))
}

/// 프로젝트 목록. 요청마다 파일을 다시 읽는다. 파일이 없으면 빈 목록.
pub fn projects(root: &Path) -> Result<Vec<Project>> {
    Ok(load(root)?.map(|config| config.projects).unwrap_or_default())
}

/// 프리셋 파일의 경로. id 는 파일 이름 한 조각이어야 한다(다른 폴더를 가리키지 못하게).
fn preset_path(root: &Path, preset: &str) -> Option<PathBuf> {
    let simple = !preset.is_empty() && preset.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    simple.then(|| root.join("templates").join("harness").join(format!("{preset}.toml")))
}

impl Project {
    fn validate(&self, root: &Path) -> Result<()> {
        let id = &self.id;
        let id_ok = (1..=40).contains(&id.len()) && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !id_ok {
            bail!("프로젝트 id '{id}' 는 영문 소문자·숫자·-(1~40자)만 쓸 수 있습니다");
        }
        if !self.repo_path.is_absolute() {
            bail!("프로젝트 '{id}' 의 repo_path 는 절대 경로여야 합니다: {}", self.repo_path.display());
        }
        if let Some(preset) = &self.preset {
            if !preset_path(root, preset).is_some_and(|p| p.is_file()) {
                bail!("프로젝트 '{id}' 의 preset '{preset}' 이(가) templates/harness 에 없습니다");
            }
        }
        if let Some(remote) = &self.push_remote {
            let remote_ok = !remote.is_empty() && remote.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
            if !remote_ok {
                bail!("프로젝트 '{id}' 의 push_remote '{remote}' 는 영문·숫자·._- 만 쓸 수 있습니다");
            }
        }
        Ok(())
    }

    /// 이 프로젝트에 쓸 하네스: 프리셋이 있으면 그 템플릿, 없으면 루트의 harness.toml.
    pub fn harness(&self, root: &Path) -> Result<HarnessConfig> {
        let Some(preset) = &self.preset else { return HarnessConfig::load(root) };
        let path = preset_path(root, preset).with_context(|| format!("프로젝트 '{}' 의 preset '{preset}' 이 올바르지 않습니다", self.id))?;
        let text = std::fs::read_to_string(&path).with_context(|| format!("하네스 프리셋을 읽을 수 없습니다: {}", path.display()))?;
        Ok(crate::templates::parse_template(preset, &text).with_context(|| format!("하네스 템플릿 오류: {preset}.toml"))?.config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nexus-remote-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("templates").join("harness")).unwrap();
        std::fs::write(
            dir.join("templates").join("harness").join("spring-boot.toml"),
            "[template]\nname = \"Spring Boot\"\ndescription = \"d\"\n[sandbox]\nallowed_commands = [\"gradle\"]\n",
        )
        .unwrap();
        dir
    }

    /// 이 PC 에서 절대 경로인 저장소 경로(TOML 문자열에 넣을 수 있게 / 로 적는다)
    fn absolute(name: &str) -> String {
        std::env::temp_dir().join(name).to_string_lossy().replace('\\', "/")
    }

    fn write(root: &Path, text: &str) {
        std::fs::write(root.join(FILE), text).unwrap();
    }

    #[test]
    fn parses_defaults_and_projects() {
        let dir = root("parse");
        let repo = absolute("shop-api");
        write(
            &dir,
            &format!(
                r#"enabled = true
public_url = "https://forge.example.com"   # 앞단이 내주는 주소. 끝에 / 없음
port = 4788
bind = "127.0.0.1"          # 프록시가 다른 기기에 있으면 그 인터페이스 주소
trusted_proxy = true        # true 일 때만 X-Forwarded-For 의 마지막 값을 접속 주소로 본다
max_active_runs = 3         # 원격으로 시작해 진행 중인 실행(대화 포함)의 최대 수
max_stored_runs = 20        # 계정 하나가 원격으로 시작해 지우지 않은 실행의 최대 수

[[project]]
id = "shop-api"
name = "쇼핑몰 API"
repo_path = "{repo}"
preset = "spring-boot"      # templates 의 하네스 프리셋 id. 없으면 루트의 harness.toml
push_remote = "origin"      # 결과 브랜치를 올릴 git remote 이름. 없으면 이 프로젝트는 올리기를 쓸 수 없다
"#
            ),
        );
        let config = load(&dir).unwrap().unwrap();
        assert!(config.enabled && config.trusted_proxy);
        assert_eq!(config.public_url, "https://forge.example.com");
        assert_eq!((config.port, config.bind.as_str(), config.max_active_runs), (4788, "127.0.0.1", 3));
        assert_eq!(config.max_stored_runs, 20);
        assert_eq!(
            config.projects,
            [Project {
                id: "shop-api".into(),
                name: "쇼핑몰 API".into(),
                repo_path: PathBuf::from(&repo),
                preset: Some("spring-boot".into()),
                push_remote: Some("origin".into()),
            }]
        );

        // 적지 않은 값은 기본값이다.
        write(&dir, &format!("public_url = \"https://h.example\"\n[[project]]\nid = \"p1\"\nname = \"P\"\nrepo_path = \"{repo}\"\n"));
        let config = load(&dir).unwrap().unwrap();
        assert!(!config.enabled && !config.trusted_proxy);
        assert_eq!((config.port, config.bind.as_str(), config.max_active_runs), (4788, "127.0.0.1", 3));
        assert_eq!(config.max_stored_runs, 50);
        assert_eq!(config.projects[0].preset, None);
        assert_eq!(config.projects[0].push_remote, None);
        assert_eq!(projects(&dir).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_is_none() {
        let dir = root("missing");
        assert!(load(&dir).unwrap().is_none());
        assert!(projects(&dir).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_duplicate_ids_relative_paths_unknown_presets_and_bad_remote_names() {
        let dir = root("reject");
        let repo = absolute("repo");
        let long = "x".repeat(41);
        let project = |id: &str, extra: &str| format!("[[project]]\nid = \"{id}\"\nname = \"N\"\nrepo_path = \"{repo}\"\n{extra}\n");
        let cases = [
            ("dup-one", format!("{}{}", project("dup-one", ""), project("dup-one", ""))),
            ("rel-path", "[[project]]\nid = \"rel-path\"\nname = \"N\"\nrepo_path = \"work/shop\"\n".to_string()),
            ("no-preset", project("no-preset", "preset = \"nope\"")),
            ("climb", project("climb", "preset = \"../spring-boot\"")),
            ("bad-remote", project("bad-remote", "push_remote = \"origin; rm -rf /\"")),
            ("empty-remote", project("empty-remote", "push_remote = \"\"")),
            ("Bad_ID", project("Bad_ID", "")),
            (long.as_str(), project(&long, "")),
        ];
        for (id, text) in &cases {
            write(&dir, text);
            let err = format!("{:#}", load(&dir).unwrap_err());
            assert!(err.contains(id), "{id}: {err}");
            assert!(projects(&dir).is_err(), "{id}");
        }
        // 이름 없는 칸, 모르는 칸은 받지 않는다.
        write(&dir, "port = \"x\"\n");
        assert!(load(&dir).is_err());
        write(&dir, "prot = 4788\n");
        assert!(load(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_harness_falls_back_to_the_root_file() {
        let dir = root("harness");
        std::fs::write(dir.join("harness.toml"), "[sandbox]\nallowed_commands = [\"cargo\"]\n").unwrap();
        let repo = absolute("repo");
        write(
            &dir,
            &format!("[[project]]\nid = \"with-preset\"\nname = \"A\"\nrepo_path = \"{repo}\"\npreset = \"spring-boot\"\n[[project]]\nid = \"plain\"\nname = \"B\"\nrepo_path = \"{repo}\"\n"),
        );
        let projects = projects(&dir).unwrap();
        assert_eq!(projects[0].harness(&dir).unwrap().sandbox.allowed_commands, ["gradle"]);
        assert_eq!(projects[1].harness(&dir).unwrap().sandbox.allowed_commands, ["cargo"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
