//! AI 엔진 어댑터. `engines.toml` 에 적힌 CLI 를 구독 계정 그대로 호출해 텍스트 답을 받는다.
//! 엔진에는 도구를 주지 않는다. 행동은 대화 루프(`chat`)가 하네스를 거쳐 수행한다.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::hooks::{kill_tree, shell};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputKind {
    #[default]
    Text,
    Json,
}

fn default_timeout() -> u64 {
    180_000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineSpec {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// 프롬프트를 표준 입력으로 받아 답을 표준 출력으로 내는 명령
    pub command: String,
    #[serde(default)]
    pub output: OutputKind,
    #[serde(default)]
    pub json_field: Option<String>,
    #[serde(default)]
    pub login_hint: Option<String>,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
}

#[derive(Deserialize)]
struct EngineFile {
    #[serde(default)]
    engine: Vec<EngineSpec>,
}

pub fn parse_engines(text: &str) -> Result<Vec<EngineSpec>> {
    let file: EngineFile = toml::from_str(text)?;
    Ok(file.engine)
}

/// `<root>/engines.toml` 을 읽는다. 파일이 없으면 빈 목록.
pub fn load_engines(root: &Path) -> Result<Vec<EngineSpec>> {
    let path = root.join("engines.toml");
    if !path.is_file() {
        return Ok(Vec::new());
    }
    parse_engines(&std::fs::read_to_string(&path)?).with_context(|| format!("engines.toml 오류: {}", path.display()))
}

/// 명령의 실행 파일이 PATH 에 있는지 확인한다(로그인 여부까지는 알 수 없다).
pub fn is_available(spec: &EngineSpec) -> bool {
    let Some(program) = spec.command.split_whitespace().next() else { return false };
    let Some(paths) = std::env::var_os("PATH") else { return false };
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".into())
            .split(';')
            .map(|e| e.to_lowercase())
            .chain(std::iter::once(String::new()))
            .collect()
    } else {
        vec![String::new()]
    };
    std::env::split_paths(&paths).any(|dir| exts.iter().any(|ext| dir.join(format!("{program}{ext}")).is_file()))
}

/// 대화 루프가 쓰는 모델 인터페이스. 테스트에서는 대본 모델로 바꿔 끼운다.
#[async_trait]
pub trait ChatModel: Send + Sync {
    fn name(&self) -> &str;
    async fn complete(&self, prompt: &str) -> Result<String>;
}

/// `EngineSpec` 의 CLI 를 호출하는 모델.
pub struct CliModel {
    pub spec: EngineSpec,
    /// CLI 를 실행할 폴더. 작업공간과 분리된 빈 폴더를 쓴다.
    pub cwd: std::path::PathBuf,
}

fn tail(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.trim().chars().collect();
    let start = chars.len().saturating_sub(max);
    chars[start..].iter().collect()
}

/// 실패한 CLI 출력에서 사용자에게 보여 줄 부분만 추린다. 오류 줄이 있으면 그것만, 없으면 끝부분.
fn error_detail(text: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| l.to_lowercase().contains("error")) {
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    if lines.is_empty() {
        return tail(text, 600);
    }
    let start = lines.len().saturating_sub(3);
    tail(&lines[start..].join("\n"), 600)
}

#[async_trait]
impl ChatModel for CliModel {
    fn name(&self) -> &str {
        &self.spec.name
    }

    async fn complete(&self, prompt: &str) -> Result<String> {
        let hint = self.spec.login_hint.clone().unwrap_or_default();
        let mut child = shell(&self.spec.command)
            .current_dir(&self.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| anyhow!("'{}' 을(를) 실행하지 못했습니다: {e}. {hint}", self.spec.id))?;
        let pid = child.id();
        let mut stdin = child.stdin.take().expect("stdin piped");
        let mut stdout = child.stdout.take().expect("stdout piped");
        let mut stderr = child.stderr.take().expect("stderr piped");
        let input = prompt.as_bytes().to_vec();
        let work = async {
            let write = async {
                let _ = stdin.write_all(&input).await;
                let _ = stdin.shutdown().await;
                drop(stdin);
            };
            let mut out = Vec::new();
            let mut err = Vec::new();
            let (_, _, _, status) =
                tokio::join!(write, stdout.read_to_end(&mut out), stderr.read_to_end(&mut err), child.wait());
            (status, String::from_utf8_lossy(&out).into_owned(), String::from_utf8_lossy(&err).into_owned())
        };
        let (status, out, err) = match tokio::time::timeout(Duration::from_millis(self.spec.timeout_ms), work).await {
            Ok(r) => r,
            Err(_) => {
                kill_tree(pid).await;
                bail!("엔진이 {}초 안에 답하지 않아 중단했습니다", self.spec.timeout_ms / 1000);
            }
        };
        let ok = status.map(|s| s.success()).unwrap_or(false);
        if !ok {
            let detail = error_detail(if err.trim().is_empty() { &out } else { &err });
            bail!("엔진 호출이 실패했습니다.\n{detail}\n{hint}");
        }
        match self.spec.output {
            OutputKind::Text => Ok(out.trim().to_string()),
            OutputKind::Json => {
                let value: serde_json::Value =
                    serde_json::from_str(out.trim()).map_err(|_| anyhow!("엔진 출력이 JSON 이 아닙니다: {}", tail(&out, 300)))?;
                if value.get("is_error").and_then(|v| v.as_bool()) == Some(true) {
                    bail!("엔진이 오류를 돌려줬습니다: {}\n{hint}", tail(&value.to_string(), 400));
                }
                let field = self.spec.json_field.as_deref().unwrap_or("result");
                value
                    .get(field)
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .ok_or_else(|| anyhow!("엔진 출력에 '{field}' 필드가 없습니다"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(command: &str, output: OutputKind) -> CliModel {
        CliModel {
            spec: EngineSpec {
                id: "t".into(),
                name: "t".into(),
                description: None,
                command: command.into(),
                output,
                json_field: Some("result".into()),
                login_hint: Some("로그인 안내".into()),
                timeout_ms: 20_000,
            },
            cwd: std::env::temp_dir(),
        }
    }

    // 표준 입력을 그대로 되돌려 주는 가짜 엔진으로 어댑터의 입출력 경로를 확인한다.
    const ECHO: &str = "node -e \"let s='';process.stdin.on('data',d=>s+=d).on('end',()=>process.stdout.write(s))\"";

    #[tokio::test]
    async fn passes_prompt_on_stdin_and_reads_text() {
        let out = spec(ECHO, OutputKind::Text).complete("한글 프롬프트 \"따옴표\" & 기호").await.unwrap();
        assert_eq!(out, "한글 프롬프트 \"따옴표\" & 기호");
    }

    #[tokio::test]
    async fn extracts_json_field_and_reports_errors() {
        let out = spec(ECHO, OutputKind::Json).complete(r#"{"result":" 답 ","is_error":false}"#).await.unwrap();
        assert_eq!(out, "답");
        let err = spec(ECHO, OutputKind::Json).complete(r#"{"result":"x","is_error":true}"#).await.unwrap_err();
        assert!(err.to_string().contains("로그인 안내"));
        let failed = spec("node -e \"console.error('not logged in');process.exit(2)\"", OutputKind::Text)
            .complete("x")
            .await
            .unwrap_err()
            .to_string();
        assert!(failed.contains("not logged in") && failed.contains("로그인 안내"), "{failed}");
    }

    #[test]
    fn error_detail_keeps_only_distinct_error_lines() {
        let noisy = "user
long prompt echo
ERROR: model not supported
ERROR: model not supported
";
        assert_eq!(error_detail(noisy), "ERROR: model not supported");
        assert_eq!(error_detail("그냥 실패"), "그냥 실패");
    }

    #[test]
    fn parses_engine_file_and_detects_availability() {
        let engines = parse_engines(
            "[[engine]]\nid='a'\nname='A'\ncommand='node -v'\n[[engine]]\nid='b'\nname='B'\ncommand='no-such-cli-xyz run'\noutput='json'\n",
        )
        .unwrap();
        assert_eq!(engines.len(), 2);
        assert_eq!(engines[0].timeout_ms, 180_000);
        assert!(is_available(&engines[0]));
        assert!(!is_available(&engines[1]));
    }
}
