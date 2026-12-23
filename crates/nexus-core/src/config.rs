//! 프로젝트별 하네스 설정(`harness.toml`).

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HarnessConfig {
    pub sandbox: Sandbox,
    pub guardrails: Guardrails,
    pub hooks: Hooks,
    pub exit_criteria: ExitCriteria,
    /// 개발 중인 앱을 Studio 에서 미리 보는 서버. 없으면 미리보기를 쓸 수 없다.
    /// 없는 값은 설정을 내보낼 때 적지 않는다(이 항목이 생기기 전에 남긴 실행 설정 스냅샷의 해시가 달라지지 않게).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<Preview>,
    /// 대화형 개발의 설정. 기본값이면 설정을 내보낼 때 적지 않는다(이 항목이 생기기 전에 남긴 실행 설정 스냅샷의
    /// 해시가 달라지지 않게).
    #[serde(skip_serializing_if = "Chat::is_default")]
    pub chat: Chat,
}

/// 지시 하나(또는 SOP 단계 하나)에서 엔진과 주고받는 횟수의 기본값
pub const DEFAULT_MAX_ITERATIONS: u32 = 12;
/// 그 횟수로 적을 수 있는 상한. 오타 하나로 구독 사용량을 다 쓰지 않게 한다.
pub const MAX_ITERATIONS_LIMIT: u32 = 60;

/// 대화형 개발의 설정(`[chat]`)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chat {
    /// 지시 하나에서 엔진과 주고받는 최대 횟수. 넘기면 그 지시를 오류로 멈춘다. SOP 단계는 단계의 `max_iterations` 로 정한다.
    pub max_iterations: u32,
}

impl Default for Chat {
    fn default() -> Self {
        Self { max_iterations: DEFAULT_MAX_ITERATIONS }
    }
}

impl Chat {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// 미리보기 서버 설정. 사람이 Studio 에서 "미리보기 시작"을 눌렀을 때만 `sandbox::serve` 로 띄운다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preview {
    /// 개발 서버를 띄우는 셸 명령. `{port}` 는 하네스가 고른 포트, `{host}` 는 들을 주소로 바뀐다
    /// (이 PC 에서 실행하면 127.0.0.1, 컨테이너에서는 0.0.0.0). 같은 값이 `PORT`·`HOST` 환경 변수로도 들어간다.
    pub command: String,
    /// 처음 보여 줄 경로
    pub path: String,
    /// runtime = "docker" 일 때 미리보기 컨테이너의 네트워크. 포트를 열어야 하므로 "none" 은 쓸 수 없다.
    pub network: String,
    /// 서버가 응답하기를 기다리는 시간. 넘으면 미리보기를 멈춘다.
    pub ready_timeout_ms: u64,
}

impl Default for Preview {
    fn default() -> Self {
        Self { command: String::new(), path: "/".into(), network: "bridge".into(), ready_timeout_ms: 180_000 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    /// 이 PC 에서 직접 실행 (격리 없음)
    #[default]
    Host,
    /// 작업공간만 마운트한 Docker 컨테이너에서 실행
    Docker,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Sandbox {
    pub runtime: Runtime,
    /// runtime = "docker" 일 때 쓰는 이미지. 검증 도구가 들어 있어야 한다.
    pub image: String,
    /// 컨테이너 네트워크. "none" 이면 외부와 완전히 차단된다.
    pub network: String,
    pub memory_mb: u64,
    pub cpus: f64,
    /// 명령 하나의 실행 제한 시간
    pub timeout_ms: u64,
    /// 에이전트가 실행할 수 있는 명령 접두어. 비어 있으면 제한 없음.
    pub allowed_commands: Vec<String>,
    /// 실행이 살아 있는 동안 컨테이너 하나를 띄워 두고 명령마다 다시 쓴다. 끄면 명령마다 새로 띄운다.
    /// 기본값(켬)이면 설정을 내보낼 때 적지 않는다(앞서 남긴 실행 설정 스냅샷의 해시가 달라지지 않게).
    #[serde(skip_serializing_if = "is_true")]
    pub reuse_container: bool,
    /// 이미지에 미리 받아 둬 네트워크 없이 쓸 수 있는 패키지(이름과 버전). 에이전트의 프롬프트에 실린다.
    /// 비어 있으면 설정을 내보낼 때 적지 않는다(이 항목이 생기기 전에 남긴 실행 설정 스냅샷의 해시가 달라지지 않게).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<String>,
}

impl Default for Sandbox {
    fn default() -> Self {
        Self {
            runtime: Runtime::Host,
            image: "node:24-alpine".into(),
            network: "none".into(),
            memory_mb: 1024,
            cpus: 2.0,
            timeout_ms: 30_000,
            allowed_commands: Vec::new(),
            reuse_container: true,
            packages: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Guardrails {
    pub blocked_commands: Vec<String>,
    pub blocked_paths: Vec<String>,
    pub scan_secrets: bool,
}

impl Default for Guardrails {
    fn default() -> Self {
        Self { blocked_commands: Vec::new(), blocked_paths: Vec::new(), scan_secrets: true }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Hooks {
    /// 완료 조건 검사 직전에 실행할 명령
    pub pre_exit: Vec<String>,
    /// 언어 → 파일 수정 직후 실행할 명령. `{file}` 은 수정된 파일 경로로 치환된다.
    pub post_edit: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExitCriteria {
    pub require_hooks_pass: bool,
    pub min_test_coverage: Option<f64>,
    /// pre_exit 출력에서 커버리지(%)를 뽑아내는 정규식. 첫 캡처 그룹이 숫자여야 한다.
    pub coverage_regex: String,
    pub max_self_heal_retries: u32,
    /// 목표에 ID 를 붙여 적은 요구사항(`- AC-1: ...`)마다 그 ID 를 단 테스트가 통과해야 완료로 본다.
    /// 꺼져 있어도 판정 결과는 기록에 남는다(참고용). 꺼진 값은 설정을 내보낼 때 적지 않는다
    /// (이 항목이 생기기 전에 남긴 실행 설정 스냅샷의 해시가 달라지지 않게 하기 위해서다).
    #[serde(skip_serializing_if = "is_false")]
    pub require_requirements: bool,
}

fn is_true(value: &bool) -> bool {
    *value
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Default for ExitCriteria {
    fn default() -> Self {
        Self {
            require_hooks_pass: true,
            min_test_coverage: None,
            coverage_regex: r"all files\s*\|\s*([\d.]+)".into(),
            max_self_heal_retries: 3,
            require_requirements: false,
        }
    }
}

impl HarnessConfig {
    pub fn parse(text: &str) -> Result<Self> {
        let config: Self = toml::from_str(text)?;
        if !(1..=MAX_ITERATIONS_LIMIT).contains(&config.chat.max_iterations) {
            anyhow::bail!("[chat] max_iterations 는 1 에서 {MAX_ITERATIONS_LIMIT} 사이여야 합니다");
        }
        Ok(config)
    }

    /// `<root>/harness.toml` 을 읽는다. 파일이 없으면 기본값이되, 명령은 컨테이너에서 실행한다.
    /// 설정 파일을 잃어버렸다고 격리 없이 이 PC 에서 명령을 실행하게 되지 않게 한다.
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join("harness.toml");
        if !path.is_file() {
            let mut config = Self::default();
            config.sandbox.runtime = Runtime::Docker;
            return Ok(config);
        }
        let text = std::fs::read_to_string(&path)?;
        Self::parse(&text).with_context(|| format!("harness.toml 오류: {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 대화의 반복 한도는 적지 않으면 12 이고, `[chat] max_iterations` 로 바꾼다. 범위를 벗어나면 설정을 받지 않는다.
    #[test]
    fn chat_iterations_default_to_twelve_and_are_bounded() {
        assert_eq!(HarnessConfig::parse("").unwrap().chat.max_iterations, 12);
        assert_eq!(HarnessConfig::parse("[chat]\nmax_iterations = 30\n").unwrap().chat.max_iterations, 30);
        for bad in [0, 61, 1000] {
            let error = HarnessConfig::parse(&format!("[chat]\nmax_iterations = {bad}\n")).unwrap_err().to_string();
            assert!(error.contains("max_iterations"), "{bad}: {error}");
        }
    }

    /// 기본값이면 내보낼 때 `[chat]` 을 적지 않는다. 이 항목이 생기기 전에 남긴 스냅샷의 해시가 그대로 맞는다.
    #[test]
    fn the_default_chat_section_is_not_written_out() {
        let plain = toml::to_string(&HarnessConfig::parse("").unwrap()).unwrap();
        assert!(!plain.contains("chat") && !plain.contains("max_iterations"), "{plain}");
        let custom = toml::to_string(&HarnessConfig::parse("[chat]\nmax_iterations = 20\n").unwrap()).unwrap();
        assert!(custom.contains("[chat]") && custom.contains("max_iterations = 20"), "{custom}");
        assert_eq!(HarnessConfig::parse(&custom).unwrap().chat.max_iterations, 20);
    }
}
