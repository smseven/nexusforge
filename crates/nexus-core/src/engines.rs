//! AI 엔진 어댑터. `engines.toml` 에 적힌 CLI 를 구독 계정 그대로 호출해 텍스트 답을 받는다.
//! 엔진에는 도구를 주지 않는다. 행동은 대화 루프(`chat`)가 하네스를 거쳐 수행한다.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use crate::attachments::Kind;
use crate::hooks::{kill_tree, own_group, read_capped_with, shell, TreeGuard};

/// 엔진 답에서 남겨 둘 최대 크기(바이트). 정상적인 답은 이보다 훨씬 작다.
const ENGINE_OUTPUT_LIMIT: usize = 16 * 1024 * 1024;

/// 엔진이 답하는 동안 받은 것을 알려 받는 함수: (새로 받은 바이트 수, 표준 출력의 조각 또는 빈 조각).
pub type Observer<'a> = dyn Fn(u64, &[u8]) + Send + Sync + 'a;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputKind {
    #[default]
    Text,
    Json,
    /// 한 줄에 JSON 하나씩 내보내는 출력. 마지막 `result` 줄이 답이고, 그 앞의 줄은 진행 상황을 보여 주는 데만 쓴다.
    #[serde(rename = "stream-json")]
    Stream,
}

/// 엔진 호출이 실패한 종류. 통계와 엔진 점검이 원인을 나눠 보여 주는 데 쓴다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ErrorKind {
    /// 제한 시간 안에 답하지 않았다
    Timeout,
    /// 로그인이 안 돼 있거나 만료됐다
    Login,
    /// 사용량 한도나 요금제 제한
    Limit,
    /// CLI 를 실행하지 못했다
    Spawn,
    /// 답의 형식이 약속과 다르다
    Output,
    Other,
}

/// 종류를 붙인 엔진 오류
#[derive(Debug)]
struct EngineError {
    kind: ErrorKind,
    message: String,
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for EngineError {}

fn failure(kind: ErrorKind, message: impl Into<String>) -> anyhow::Error {
    EngineError { kind, message: message.into() }.into()
}

/// 엔진 오류의 종류. 이 모듈이 낸 오류가 아니면 `Other`.
pub fn error_kind(error: &anyhow::Error) -> ErrorKind {
    error.downcast_ref::<EngineError>().map(|e| e.kind).unwrap_or(ErrorKind::Other)
}

/// CLI 가 낸 글에서 실패 원인을 추린다.
fn classify_failure(text: &str) -> ErrorKind {
    let lower = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if has(&["rate limit", "usage limit", "limit reached", "hit your limit", "quota", "too many requests", "429", "credit balance"]) {
        ErrorKind::Limit
    } else if has(&["log in", "login", "logged in", "unauthorized", "401", "authenticat", "invalid api key", "oauth"]) {
        ErrorKind::Login
    } else {
        ErrorKind::Other
    }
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
    /// 이미지·PDF 같은 자료를 이 엔진에 넘기는 방법. 없으면 이 엔진은 글만 받는다.
    #[serde(default)]
    pub attachments: Option<MediaSpec>,
    /// 모델을 고르는 옵션. `{model}` 자리에 고른 모델의 id 가 들어간다. 없으면 이 엔진은 모델을 고를 수 없다.
    #[serde(default)]
    pub model_arg: Option<String>,
    /// 고를 수 있는 모델(`[[engine.model]]`). 고르지 않으면 CLI 에 설정된 기본 모델을 쓴다.
    #[serde(default, rename = "model")]
    pub models: Vec<ModelChoice>,
}

/// 엔진에서 고를 수 있는 모델 하나
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelChoice {
    /// CLI 에 넘기는 모델 id
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// 명령에서 모델 옵션이 들어갈 자리. 없으면 명령 끝에 붙인다.
const MODEL_SLOT: &str = "{model_arg}";

fn place_model(command: &str, arg: &str) -> String {
    let placed = if command.contains(MODEL_SLOT) {
        command.replace(MODEL_SLOT, arg)
    } else {
        format!("{command} {arg}")
    };
    placed.split(' ').filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

impl EngineSpec {
    /// 화면에 보여 줄 모델 목록. 모델 옵션이 없는 엔진은 고를 수 없으므로 비어 있다.
    pub fn model_choices(&self) -> &[ModelChoice] {
        if self.model_arg.is_some() { &self.models } else { &[] }
    }

    /// 고른 모델로 호출하는 엔진을 만든다. `model` 이 없으면 CLI 의 기본 모델을 쓴다.
    /// 명령은 셸을 거치므로, `engines.toml` 에 적힌 id 만 받고 그 밖의 문자열은 명령에 넣지 않는다.
    pub fn with_model(mut self, model: Option<&str>) -> Result<Self> {
        let arg = match model.map(str::trim).filter(|m| !m.is_empty()) {
            None => String::new(),
            Some(id) => {
                let choice = self
                    .model_choices()
                    .iter()
                    .find(|c| c.id == id)
                    .ok_or_else(|| anyhow!("'{}' 엔진에서 고를 수 없는 모델입니다: {id}", self.id))?
                    .clone();
                if !is_model_id(id) {
                    bail!("모델 id 에 쓸 수 없는 문자가 있습니다: {id}");
                }
                self.name = format!("{} · {}", self.name, choice.name);
                self.model_arg.clone().unwrap_or_default().replace("{model}", id)
            }
        };
        self.command = place_model(&self.command, &arg);
        if let Some(media) = &mut self.attachments {
            media.command = place_model(&media.command, &arg);
        }
        Ok(self)
    }
}

/// 엔진에 이미지·PDF 를 넘기는 방법(`engines.toml` 의 `[engine.attachments]`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaSpec {
    /// 자료를 넘기는 형식
    pub mode: MediaMode,
    /// 자료가 있을 때 대신 쓰는 명령. 도구를 끈 것은 `command` 와 같아야 한다.
    pub command: String,
    /// 이 엔진이 받는 자료 종류
    pub kinds: Vec<Kind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaMode {
    /// 표준 입력으로 사용자 메시지 JSON 한 줄을 준다(글·이미지·문서 블록). 답은 줄 단위 JSON 의 마지막 `result`.
    Messages,
}

/// 엔진 호출에 함께 넘길 자료 하나
#[derive(Debug, Clone)]
pub struct MediaInput {
    pub name: String,
    pub kind: Kind,
    pub media_type: String,
    pub data: Vec<u8>,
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

/// 엔진 점검 결과. 설치 → 버전 → 실제 호출 순으로 본다.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineCheck {
    /// CLI 가 PATH 에 있는지
    pub installed: bool,
    /// `<CLI> --version` 의 첫 줄
    pub version: Option<String>,
    /// 짧은 시험 호출이 답을 돌려줬는지. 구독 로그인이 돼 있어야 성공한다.
    pub ok: bool,
    pub duration_ms: u64,
    pub error_kind: Option<ErrorKind>,
    pub error: Option<String>,
    /// 시험 호출에서 CLI 가 실제로 쓴 모델(출력에 적혀 있을 때). 모델을 고르지 않았으면 CLI 의 기본 모델이다.
    pub model: Option<String>,
    /// `model` 이 엔진의 모델 목록에 있는지
    pub model_listed: Option<bool>,
    /// 점검이 목록에 새로 더한 모델 id
    pub added_model: Option<String>,
    /// 목록에 더하지 못한 이유
    pub model_error: Option<String>,
}

/// 시험 호출을 기다리는 최대 시간
const CHECK_TIMEOUT_MS: u64 = 90_000;

/// 이 엔진을 지금 쓸 수 있는지 확인한다. 실제로 한 번 호출하므로 구독 사용량을 조금 쓴다.
pub async fn check(spec: &EngineSpec, cwd: &Path) -> EngineCheck {
    let mut result = EngineCheck {
        installed: is_available(spec),
        version: None,
        ok: false,
        duration_ms: 0,
        error_kind: None,
        error: None,
        model: None,
        model_listed: None,
        added_model: None,
        model_error: None,
    };
    if !result.installed {
        result.error_kind = Some(ErrorKind::Spawn);
        result.error = Some("CLI 를 PATH 에서 찾을 수 없습니다".into());
        return result;
    }
    // 프로그램 이름은 `engines.toml` 의 명령에서 온다. 화면이 보낸 글은 명령에 넣지 않는다.
    let program = spec.command.split_whitespace().next().unwrap_or_default();
    let version = crate::hooks::run_shell(&format!("{program} --version"), cwd, 15_000).await;
    if version.exit_code == Some(0) {
        result.version = version.output.lines().map(str::trim).find(|l| !l.is_empty()).map(|l| l.chars().take(120).collect());
    }
    let mut spec = spec.clone();
    spec.timeout_ms = spec.timeout_ms.min(CHECK_TIMEOUT_MS);
    let started = std::time::Instant::now();
    let answer = CliModel { spec: spec.clone(), cwd: cwd.to_path_buf() }.complete_reported("Reply with exactly this word and nothing else: OK", &[], &|_, _| {}).await;
    result.duration_ms = started.elapsed().as_millis() as u64;
    match answer {
        Ok((text, model)) if !text.trim().is_empty() => {
            result.ok = true;
            result.model_listed = model.as_ref().map(|id| spec.models.iter().any(|m| &m.id == id));
            result.model = model;
        }
        Ok(_) => {
            result.error_kind = Some(ErrorKind::Output);
            result.error = Some("엔진이 빈 답을 돌려줬습니다".into());
        }
        Err(e) => {
            result.error_kind = Some(error_kind(&e));
            result.error = Some(format!("{e:#}"));
        }
    }
    result
}

/// 점검으로 찾은 CLI 의 기본 모델이 목록에 없으면 목록 맨 앞에 더한다. CLI 를 올리면 기본 모델이 새 모델로 바뀌므로,
/// 점검할 때마다 목록이 CLI 가 권하는 최신 모델을 따라간다. 모델을 골라 점검했으면(`chosen`) 그 모델의 확인일 뿐이라 더하지 않는다.
pub fn adopt_checked_model(root: &Path, spec: &EngineSpec, chosen: bool, result: &mut EngineCheck) {
    let (false, Some(false), Some(id)) = (chosen, result.model_listed, result.model.clone()) else { return };
    if spec.model_arg.is_none() {
        result.model_error = Some("이 엔진은 모델을 고르는 옵션(model_arg)이 없어 목록에 더할 수 없습니다".into());
        return;
    }
    let model = ModelChoice { id: id.clone(), name: id.clone(), description: Some("엔진 점검에서 찾은 CLI 의 기본 모델".into()) };
    match insert_model(root, &spec.id, &model, true) {
        Ok(()) => {
            result.added_model = Some(id);
            result.model_listed = Some(true);
        }
        Err(e) => result.model_error = Some(format!("{e:#}")),
    }
}

/// CLI 출력에서 이번 호출에 쓴 모델 id 를 찾는다. 줄 단위 JSON 이면 `system`/`init` 줄의 `model`,
/// 아니면 머리말의 `model: <id>` 줄(표준 오류를 먼저 본다). 셸에 들어갈 수 없는 글자가 있으면 버린다.
fn reported_model(out: &str, err: &str) -> Option<String> {
    let from_json = out.lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok()).find_map(|v| {
        (v.get("type").and_then(|t| t.as_str()) == Some("system") && v.get("subtype").and_then(|t| t.as_str()) == Some("init"))
            .then(|| v.get("model").and_then(|m| m.as_str()).map(str::to_string))
            .flatten()
    });
    let from_header = || {
        [err, out].into_iter().find_map(|text| {
            text.lines().find_map(|line| line.trim().strip_prefix("model:").map(|rest| rest.trim().to_string()).filter(|id| !id.contains(' ')))
        })
    };
    from_json.or_else(from_header).filter(|id| is_model_id(id))
}

/// 모델 id 에 쓸 수 있는 글자만 있는지. 이 값은 엔진을 부르는 셸 명령에 들어간다.
fn is_model_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 100 && !id.starts_with('-') && id.chars().all(|c| c.is_ascii_alphanumeric() || "._-[]:".contains(c))
}

/// `engines.toml` 을 고치는 동안 잡는 잠금
static ENGINES_FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `engines.toml` 의 엔진 하나에서 `[[engine.model]]` 목록을 고친다. 주석과 나머지 내용은 그대로 둔다.
fn edit_models(root: &Path, engine: &str, change: impl FnOnce(&mut toml_edit::ArrayOfTables) -> Result<()>) -> Result<()> {
    let _guard = ENGINES_FILE.lock().unwrap_or_else(|e| e.into_inner());
    let path = root.join("engines.toml");
    let text = std::fs::read_to_string(&path).context("engines.toml 을 읽을 수 없습니다")?;
    let mut doc: toml_edit::DocumentMut = text.parse().context("engines.toml 형식 오류")?;
    let table = doc
        .get_mut("engine")
        .and_then(|e| e.as_array_of_tables_mut())
        .and_then(|list| list.iter_mut().find(|t| t.get("id").and_then(|v| v.as_str()) == Some(engine)))
        .ok_or_else(|| anyhow!("엔진 '{engine}' 이(가) engines.toml 에 없습니다"))?;
    if table.get("model_arg").is_none() {
        bail!("이 엔진은 모델을 고르는 옵션(model_arg)이 없어 모델을 추가할 수 없습니다");
    }
    let models = table
        .entry("model")
        .or_insert(toml_edit::Item::ArrayOfTables(toml_edit::ArrayOfTables::new()))
        .as_array_of_tables_mut()
        .ok_or_else(|| anyhow!("engines.toml 의 model 항목 형식이 올바르지 않습니다"))?;
    change(models)?;
    let next = doc.to_string();
    // 저장하기 전에 다시 읽어 본다. 읽을 수 없는 파일을 남기면 모든 엔진을 쓸 수 없게 된다.
    parse_engines(&next).context("고친 engines.toml 을 읽을 수 없어 저장하지 않았습니다")?;
    crate::fsutil::write_atomic(&path, next.as_bytes())
}

/// 엔진에 고를 수 있는 모델을 추가한다. 명령은 바꿀 수 없고 모델 항목만 더한다.
pub fn add_model(root: &Path, engine: &str, model: &ModelChoice) -> Result<()> {
    insert_model(root, engine, model, false)
}

/// 모델 항목을 목록 끝에, `front` 면 맨 앞에 더한다.
fn insert_model(root: &Path, engine: &str, model: &ModelChoice, front: bool) -> Result<()> {
    let id = model.id.trim();
    let name = model.name.trim();
    if !is_model_id(id) {
        bail!("모델 id 에는 영문, 숫자, . _ - [ ] : 만 쓸 수 있습니다");
    }
    if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        bail!("모델 이름은 한 줄, 1~80자로 적으세요");
    }
    let description = model.description.as_deref().map(str::trim).filter(|d| !d.is_empty());
    if description.is_some_and(|d| d.chars().count() > 200 || d.chars().any(char::is_control)) {
        bail!("설명은 한 줄, 200자 이하로 적으세요");
    }
    edit_models(root, engine, |models| {
        if models.iter().any(|m| m.get("id").and_then(|v| v.as_str()) == Some(id)) {
            bail!("이미 있는 모델입니다: {id}");
        }
        let mut table = toml_edit::Table::new();
        table["id"] = toml_edit::value(id);
        table["name"] = toml_edit::value(name);
        if let Some(text) = description {
            table["description"] = toml_edit::value(text);
        }
        table.decor_mut().set_prefix("\n");
        if front {
            // 첫 모델과 같은 위치를 주고 배열 앞에 둔다. 위치가 같으면 배열 순서대로 적힌다.
            if let Some(position) = models.iter().filter_map(|m| m.position()).min() {
                table.set_position(Some(position));
            }
            let rest: Vec<toml_edit::Table> = models.iter().cloned().collect();
            models.clear();
            models.push(table);
            for old in rest {
                models.push(old);
            }
            return Ok(());
        }
        // 같은 엔진의 마지막 모델 바로 뒤에 놓는다. 위치를 적지 않으면 파일 끝(다음 엔진 뒤)에 붙어 다른 엔진의 모델이 된다.
        if let Some(position) = models.iter().filter_map(|m| m.position()).max() {
            table.set_position(Some(position));
        }
        models.push(table);
        Ok(())
    })
}

/// 엔진의 모델 목록에서 하나를 뺀다.
pub fn remove_model(root: &Path, engine: &str, id: &str) -> Result<()> {
    edit_models(root, engine, |models| {
        let index = models
            .iter()
            .position(|m| m.get("id").and_then(|v| v.as_str()) == Some(id))
            .ok_or_else(|| anyhow!("목록에 없는 모델입니다: {id}"))?;
        models.remove(index);
        Ok(())
    })
}

/// 대화 루프가 쓰는 모델 인터페이스. 테스트에서는 대본 모델로 바꿔 끼운다.
#[async_trait]
pub trait ChatModel: Send + Sync {
    fn name(&self) -> &str;
    async fn complete(&self, prompt: &str) -> Result<String>;

    /// 이 모델이 글과 함께 받을 수 있는 자료 종류. 기본은 없음(글만 받는다).
    fn media_kinds(&self) -> Vec<Kind> {
        Vec::new()
    }

    /// 자료와 함께 답을 받는다. 자료가 없으면 `complete` 와 같다.
    async fn complete_with(&self, prompt: &str, media: &[MediaInput]) -> Result<String> {
        if media.is_empty() {
            return self.complete(prompt).await;
        }
        bail!("이 엔진은 이미지나 문서를 받을 수 없습니다. 글 파일만 넘길 수 있습니다")
    }

    /// `complete_with` 와 같고, 답을 받는 동안 `on_output` 으로 알려 준다: 새로 받은 바이트 수와, 그것이 표준 출력이면
    /// 그 조각(표준 오류면 빈 조각). 조각은 진행 표시에만 쓴다([`crate::drafting`]).
    async fn complete_observed(&self, prompt: &str, media: &[MediaInput], on_output: &Observer<'_>) -> Result<String> {
        let _ = on_output;
        self.complete_with(prompt, media).await
    }

    /// `complete_observed` 와 같고, 엔진이 이번 호출에 실제로 쓴 모델도 돌려준다(알 수 없으면 `None`).
    async fn complete_reported(&self, prompt: &str, media: &[MediaInput], on_output: &Observer<'_>) -> Result<(String, Option<String>)> {
        self.complete_observed(prompt, media, on_output).await.map(|answer| (answer, None))
    }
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

impl CliModel {
    /// 명령을 실행해 `input` 을 표준 입력으로 주고 표준 출력과 표준 오류를 돌려준다. 실패와 시간 초과는 오류로 돌려준다.
    async fn run(&self, command: &str, input: Vec<u8>, on_output: &Observer<'_>) -> Result<(String, String)> {
        let hint = self.spec.login_hint.clone().unwrap_or_default();
        let mut child = own_group(&mut shell(command))
            .current_dir(&self.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| failure(ErrorKind::Spawn, format!("'{}' 을(를) 실행하지 못했습니다: {e}. {hint}", self.spec.id)))?;
        let pid = child.id();
        // 중단 요청으로 이 호출을 버리면 셸 아래의 CLI 까지 끝낸다. 셸만 죽으면 CLI 가 남아 구독 사용량을 쓴다.
        let guard = TreeGuard::new(pid);
        let mut stdin = child.stdin.take().expect("stdin piped");
        let stdout = child.stdout.take().expect("stdout piped");
        let stderr = child.stderr.take().expect("stderr piped");
        let on_stdout = |chunk: &[u8]| on_output(chunk.len() as u64, chunk);
        let on_stderr = |chunk: &[u8]| on_output(chunk.len() as u64, &[]);
        let work = async {
            let write = async {
                let _ = stdin.write_all(&input).await;
                let _ = stdin.shutdown().await;
                drop(stdin);
            };
            let (_, out, err, status) =
                tokio::join!(
                    write,
                    read_capped_with(stdout, ENGINE_OUTPUT_LIMIT, &on_stdout),
                    read_capped_with(stderr, ENGINE_OUTPUT_LIMIT, &on_stderr),
                    child.wait()
                );
            (status, String::from_utf8_lossy(&out).into_owned(), String::from_utf8_lossy(&err).into_owned())
        };
        let (status, out, err) = match tokio::time::timeout(Duration::from_millis(self.spec.timeout_ms), work).await {
            Ok(r) => {
                guard.finished();
                r
            }
            Err(_) => {
                kill_tree(pid).await;
                guard.finished();
                return Err(failure(ErrorKind::Timeout, format!("엔진이 {}초 안에 답하지 않아 중단했습니다", self.spec.timeout_ms / 1000)));
            }
        };
        let ok = status.map(|s| s.success()).unwrap_or(false);
        if !ok {
            // 줄 단위 JSON 출력이면 마지막 `result` 줄에 사람이 읽을 이유가 있다.
            let told = last_result(&out).and_then(|v| v.get("result").and_then(|r| r.as_str()).map(str::to_string)).filter(|t| !t.trim().is_empty());
            let detail = match told {
                Some(text) => tail(&text, 600),
                None => error_detail(if err.trim().is_empty() { &out } else { &err }),
            };
            return Err(failure(classify_failure(&detail), format!("엔진 호출이 실패했습니다.\n{detail}\n{hint}")));
        }
        Ok((out, err))
    }

    /// 기본 명령의 표준 출력에서 답을 꺼낸다.
    fn answer(&self, out: &str) -> Result<String> {
        let hint = self.spec.login_hint.clone().unwrap_or_default();
        match self.spec.output {
            OutputKind::Text => Ok(out.trim().to_string()),
            OutputKind::Stream => stream_answer(out, &hint),
            OutputKind::Json => {
                let value: serde_json::Value = serde_json::from_str(out.trim())
                    .map_err(|_| failure(ErrorKind::Output, format!("엔진 출력이 JSON 이 아닙니다: {}", tail(out, 300))))?;
                if value.get("is_error").and_then(|v| v.as_bool()) == Some(true) {
                    let reason = value.get(self.spec.json_field.as_deref().unwrap_or("result")).and_then(|v| v.as_str()).unwrap_or_default();
                    return Err(failure(classify_failure(reason), format!("엔진이 오류를 돌려줬습니다: {}\n{hint}", tail(&value.to_string(), 400))));
                }
                let field = self.spec.json_field.as_deref().unwrap_or("result");
                value
                    .get(field)
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .ok_or_else(|| failure(ErrorKind::Output, format!("엔진 출력에 '{field}' 필드가 없습니다")))
            }
        }
    }
}

/// 줄 단위 JSON 출력의 마지막 `result` 줄
fn last_result(out: &str) -> Option<serde_json::Value> {
    out.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
        .find(|v| v.get("type").and_then(|t| t.as_str()) == Some("result"))
}

/// 줄 단위 JSON 출력에서 답을 꺼낸다.
fn stream_answer(out: &str, hint: &str) -> Result<String> {
    let result = last_result(out)
        .ok_or_else(|| failure(ErrorKind::Output, format!("엔진 출력에서 답을 찾지 못했습니다: {}", tail(out, 300))))?;
    if result.get("is_error").and_then(|v| v.as_bool()) == Some(true) {
        // 종류는 사람이 읽는 이유에서만 판단한다. JSON 전체에는 id 나 사용량 숫자(`429`, `401`)가 섞여 있다.
        let reason = result.get("result").and_then(|v| v.as_str()).unwrap_or_default();
        return Err(failure(classify_failure(reason), format!("엔진이 오류를 돌려줬습니다: {}\n{hint}", tail(&result.to_string(), 400))));
    }
    result
        .get("result")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .ok_or_else(|| failure(ErrorKind::Output, "엔진 출력에 답이 없습니다"))
}

#[async_trait]
impl ChatModel for CliModel {
    fn name(&self) -> &str {
        &self.spec.name
    }

    async fn complete(&self, prompt: &str) -> Result<String> {
        self.complete_observed(prompt, &[], &|_, _| {}).await
    }

    fn media_kinds(&self) -> Vec<Kind> {
        self.spec.attachments.as_ref().map(|a| a.kinds.clone()).unwrap_or_default()
    }

    async fn complete_with(&self, prompt: &str, media: &[MediaInput]) -> Result<String> {
        self.complete_observed(prompt, media, &|_, _| {}).await
    }

    async fn complete_observed(&self, prompt: &str, media: &[MediaInput], on_output: &Observer<'_>) -> Result<String> {
        self.complete_reported(prompt, media, on_output).await.map(|(answer, _)| answer)
    }

    async fn complete_reported(&self, prompt: &str, media: &[MediaInput], on_output: &Observer<'_>) -> Result<(String, Option<String>)> {
        let hint = self.spec.login_hint.clone().unwrap_or_default();
        if !media.is_empty() {
            let Some(spec) = &self.spec.attachments else {
                bail!("이 엔진은 이미지나 문서를 받을 수 없습니다. 글 파일만 넘길 수 있습니다")
            };
            if let Some(bad) = media.iter().find(|m| !spec.kinds.contains(&m.kind)) {
                bail!("{} 은(는) {} 을(를) 받을 수 없습니다", self.spec.name, bad.kind.label());
            }
            let MediaMode::Messages = spec.mode;
            let (out, err) = self.run(&spec.command, messages_input(prompt, media), on_output).await?;
            return Ok((stream_answer(&out, &hint)?, reported_model(&out, &err)));
        }
        let (out, err) = self.run(&self.spec.command, prompt.as_bytes().to_vec(), on_output).await?;
        Ok((self.answer(&out)?, reported_model(&out, &err)))
    }
}

/// 자료와 프롬프트를 사용자 메시지 한 줄로 만든다. 자료를 먼저, 지시를 뒤에 둔다.
fn messages_input(prompt: &str, media: &[MediaInput]) -> Vec<u8> {
    use base64::Engine as _;
    let mut content = Vec::new();
    for item in media {
        content.push(serde_json::json!({ "type": "text", "text": format!("[Attachment: {}]", item.name) }));
        let source = serde_json::json!({
            "type": "base64",
            "media_type": item.media_type,
            "data": base64::engine::general_purpose::STANDARD.encode(&item.data),
        });
        content.push(match item.kind {
            Kind::Pdf => serde_json::json!({ "type": "document", "source": source }),
            _ => serde_json::json!({ "type": "image", "source": source }),
        });
    }
    content.push(serde_json::json!({ "type": "text", "text": prompt }));
    let message = serde_json::json!({ "type": "user", "message": { "role": "user", "content": content } });
    let mut line = message.to_string().into_bytes();
    line.push(b'\n');
    line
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
                attachments: None,
                model_arg: None,
                models: Vec::new(),
            },
            cwd: std::env::temp_dir(),
        }
    }

    const WITH_MODELS: &str = r#"
[[engine]]
id = "a"
name = "A"
command = "a exec {model_arg} -"
model_arg = "-m {model}"
[engine.attachments]
mode = "messages"
command = "a media"
kinds = ["pdf"]
[[engine.model]]
id = "big-2"
name = "Big 2"
description = "큰 모델"
[[engine.model]]
id = "bad;rm"
name = "Bad"

[[engine]]
id = "b"
name = "B"
command = "b run"
[[engine.model]]
id = "x"
name = "X"
"#;

    #[test]
    fn chosen_model_is_placed_in_both_commands_and_only_listed_ids_are_accepted() {
        let engines = parse_engines(WITH_MODELS).unwrap();
        let a = engines[0].clone();
        assert_eq!(a.model_choices().len(), 2);
        assert_eq!(a.models[0], ModelChoice { id: "big-2".into(), name: "Big 2".into(), description: Some("큰 모델".into()) });

        let picked = a.clone().with_model(Some("big-2")).unwrap();
        assert_eq!(picked.command, "a exec -m big-2 -");
        assert_eq!(picked.attachments.unwrap().command, "a media -m big-2");
        assert_eq!(picked.name, "A · Big 2");

        // 고르지 않으면 자리만 지우고 CLI 의 기본 모델을 쓴다.
        let default = a.clone().with_model(None).unwrap();
        assert_eq!((default.command.as_str(), default.name.as_str()), ("a exec -", "A"));
        assert_eq!(a.clone().with_model(Some("  ")).unwrap().command, "a exec -");

        // 목록에 없는 문자열과 셸 문자가 든 id 는 명령에 넣지 않는다.
        assert!(a.clone().with_model(Some("big-2; calc")).is_err());
        assert!(a.clone().with_model(Some("bad;rm")).is_err());

        // 모델 옵션이 없는 엔진은 모델을 고를 수 없다.
        let b = engines[1].clone();
        assert!(b.model_choices().is_empty());
        assert!(b.clone().with_model(Some("x")).is_err());
        assert_eq!(b.with_model(None).unwrap().command, "b run");
    }

    #[test]
    fn project_engines_offer_at_least_five_models_each() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let engines = load_engines(&root).unwrap();
        assert!(!engines.is_empty());
        for engine in engines {
            let count = engine.model_choices().len();
            // 점검이 새 기본 모델을 더하므로 위쪽 한도는 두지 않는다.
            assert!(count >= 5, "{}: 모델 {count}개", engine.id);
            for choice in engine.model_choices() {
                let picked = engine.clone().with_model(Some(&choice.id)).unwrap();
                assert!(picked.command.contains(&choice.id) && !picked.command.contains('{'), "{}", picked.command);
                if let Some(media) = picked.attachments {
                    assert!(media.command.contains(&choice.id), "{}", media.command);
                }
            }
            assert!(!engine.with_model(None).unwrap().command.contains('{'));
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

    // 사용자 메시지 한 줄을 받아, 줄 단위 JSON 으로 답하는 가짜 엔진. 받은 블록 수와 지시를 답에 적는다.
    const MESSAGES: &str = "node -e \"let s='';process.stdin.on('data',d=>s+=d).on('end',()=>{const c=JSON.parse(s).message.content;const n=t=>c.filter(b=>b.type===t).length;console.log(JSON.stringify({type:'system'}));console.log(JSON.stringify({type:'result',is_error:c.at(-1).text==='fail',result:'images='+n('image')+' docs='+n('document')+' labels='+c.filter(b=>b.type==='text').slice(0,-1).map(b=>b.text).join('|')+' ask='+c.at(-1).text+' first='+c[1].source.media_type+':'+c[1].source.data}))})\"";

    fn media_spec() -> CliModel {
        let mut model = spec(ECHO, OutputKind::Text);
        model.spec.attachments = Some(MediaSpec { mode: MediaMode::Messages, command: MESSAGES.into(), kinds: vec![Kind::Image, Kind::Pdf] });
        model
    }

    #[tokio::test]
    async fn sends_images_and_documents_as_message_blocks() {
        let model = media_spec();
        assert_eq!(model.media_kinds(), [Kind::Image, Kind::Pdf]);
        let media = [
            MediaInput { name: "화면.png".into(), kind: Kind::Image, media_type: "image/png".into(), data: b"hi".to_vec() },
            MediaInput { name: "spec.pdf".into(), kind: Kind::Pdf, media_type: "application/pdf".into(), data: b"%PDF-".to_vec() },
        ];
        let out = model.complete_with("이 화면을 설명해줘", &media).await.unwrap();
        // 자료가 먼저, 지시가 마지막이다. 내용은 base64 로 실린다("hi" = aGk=).
        assert_eq!(out, "images=1 docs=1 labels=[Attachment: 화면.png]|[Attachment: spec.pdf] ask=이 화면을 설명해줘 first=image/png:aGk=");
        // 자료가 없으면 평소 명령을 그대로 쓴다.
        assert_eq!(model.complete_with("그냥 글", &[]).await.unwrap(), "그냥 글");
        // 엔진이 오류를 돌려주면 로그인 안내와 함께 알린다.
        let failed = model.complete_with("fail", &media).await.unwrap_err().to_string();
        assert!(failed.contains("오류") && failed.contains("로그인 안내"), "{failed}");
    }

    #[tokio::test]
    async fn refuses_media_the_engine_cannot_take() {
        let image = [MediaInput { name: "a.png".into(), kind: Kind::Image, media_type: "image/png".into(), data: vec![1] }];
        // 자료를 받는 방법이 없는 엔진
        let plain = spec(ECHO, OutputKind::Text);
        assert!(plain.media_kinds().is_empty());
        assert!(plain.complete_with("x", &image).await.unwrap_err().to_string().contains("받을 수 없습니다"));
        // 이미지만 받는 엔진에 PDF
        let mut images_only = media_spec();
        images_only.spec.attachments.as_mut().unwrap().kinds = vec![Kind::Image];
        let pdf = [MediaInput { name: "a.pdf".into(), kind: Kind::Pdf, media_type: "application/pdf".into(), data: vec![1] }];
        assert!(images_only.complete_with("x", &pdf).await.unwrap_err().to_string().contains("PDF"));
    }

    #[test]
    fn parses_attachment_section_of_the_engine_file() {
        let engines = parse_engines(
            "[[engine]]\nid='a'\nname='A'\ncommand='a'\n[engine.attachments]\nmode='messages'\ncommand='a --json'\nkinds=['image','pdf']\n[[engine]]\nid='b'\nname='B'\ncommand='b'\n",
        )
        .unwrap();
        let media = engines[0].attachments.as_ref().unwrap();
        assert_eq!((media.mode, media.command.as_str(), media.kinds.as_slice()), (MediaMode::Messages, "a --json", &[Kind::Image, Kind::Pdf][..]));
        assert!(engines[1].attachments.is_none());
    }

    #[tokio::test]
    async fn stream_output_reports_bytes_and_returns_the_last_result() {
        let command = "node -e \"process.stdin.resume().on('end',()=>{console.log(JSON.stringify({type:'stream_event',x:'a'.repeat(50)}));console.log(JSON.stringify({type:'result',result:' 답 ',is_error:false}))})\"";
        let seen = std::sync::atomic::AtomicU64::new(0);
        let stdout = std::sync::Mutex::new(Vec::new());
        let out = spec(command, OutputKind::Stream)
            .complete_observed("x", &[], &|n, chunk| {
                seen.fetch_add(n, std::sync::atomic::Ordering::SeqCst);
                stdout.lock().unwrap().extend_from_slice(chunk);
            })
            .await
            .unwrap();
        assert_eq!(out, "답");
        assert!(seen.load(std::sync::atomic::Ordering::SeqCst) > 80);
        // 관찰 함수는 표준 출력의 조각을 그대로 받는다.
        let stdout = String::from_utf8(stdout.into_inner().unwrap()).unwrap();
        assert!(stdout.contains("\"type\":\"stream_event\"") && stdout.contains("\"type\":\"result\""), "{stdout}");
    }

    /// 조각으로 답하는 엔진에서, 받는 중인 답의 행동을 읽을 수 있다. 표준 오류는 조각으로 오지 않는다.
    #[tokio::test]
    async fn the_observer_can_follow_the_action_being_drafted() {
        let script = "const d=t=>console.log(JSON.stringify({type:'stream_event',event:{type:'content_block_delta',delta:{type:'text_delta',text:t}}}));\
process.stdin.resume().on('end',()=>{console.error('{\\\"type\\\":\\\"stream_event\\\"} noise on stderr');\
d('{\\\"actions\\\":[{\\\"type\\\":\\\"write\\\",');d('\\\"path\\\":\\\"src/app.mjs\\\",\\\"content\\\":\\\"secret body');\
console.log(JSON.stringify({type:'result',result:'{}',is_error:false}))})";
        let command = format!("node -e \"{script}\"");
        let draft = std::sync::Mutex::new(crate::drafting::Draft::default());
        spec(&command, OutputKind::Stream).complete_observed("x", &[], &|_, chunk| draft.lock().unwrap().push(chunk)).await.unwrap();
        let seen = draft.into_inner().unwrap().current().unwrap();
        assert_eq!((seen.actions, seen.kind.as_str(), seen.target.as_str()), (1, "write", "src/app.mjs"));
    }

    #[tokio::test]
    async fn failures_carry_their_kind() {
        let kind = |e: anyhow::Error| error_kind(&e);
        let login = spec("node -e \"console.error('not logged in');process.exit(2)\"", OutputKind::Text).complete("x").await.unwrap_err();
        assert_eq!(kind(login), ErrorKind::Login);
        let limit = "node -e \"console.log(JSON.stringify({type:'result',is_error:true,result:'You hit your limit'}));process.exit(1)\"";
        let limit = spec(limit, OutputKind::Stream).complete("x").await.unwrap_err();
        assert!(limit.to_string().contains("hit your limit") && !limit.to_string().contains("is_error"), "{limit}");
        assert_eq!(kind(limit), ErrorKind::Limit);
        assert_eq!(kind(spec(ECHO, OutputKind::Stream).complete("plain").await.unwrap_err()), ErrorKind::Output);
        let mut slow = spec("node -e \"setTimeout(()=>{},20000)\"", OutputKind::Text);
        slow.spec.timeout_ms = 300;
        assert_eq!(kind(slow.complete("x").await.unwrap_err()), ErrorKind::Timeout);
    }

    #[test]
    fn models_are_added_to_and_removed_from_the_right_engine_without_touching_the_rest() {
        let dir = std::env::temp_dir().join(format!("nexus-models-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let project = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../engines.toml")).unwrap();
        std::fs::write(dir.join("engines.toml"), &project).unwrap();
        let models = |id: &str| -> Vec<String> {
            load_engines(&dir).unwrap().into_iter().find(|e| e.id == id).unwrap().models.into_iter().map(|m| m.id).collect()
        };
        let (claude, codex) = (models("claude"), models("codex"));
        let choice = |id: &str| ModelChoice { id: id.into(), name: "새 모델".into(), description: Some("시험용".into()) };
        add_model(&dir, "claude", &choice("claude-next-9")).unwrap();
        assert_eq!(models("claude"), [claude.clone(), vec!["claude-next-9".into()]].concat());
        assert_eq!(models("codex"), codex, "다른 엔진의 목록은 그대로다");
        let text = std::fs::read_to_string(dir.join("engines.toml")).unwrap();
        for line in project.lines() {
            assert!(text.contains(line.trim_end()), "주석과 설정이 남아야 한다: {line}");
        }
        // 셸에 들어가는 값이라 옵션이나 셸 문자로 읽힐 id 는 받지 않는다.
        for bad in ["a; calc", "--yolo", "a b", "", "a\"b"] {
            assert!(add_model(&dir, "claude", &choice(bad)).is_err(), "{bad}");
        }
        assert!(add_model(&dir, "claude", &choice("claude-next-9")).is_err(), "겹치는 id");
        assert!(add_model(&dir, "none", &choice("x")).is_err());
        remove_model(&dir, "claude", "claude-next-9").unwrap();
        assert_eq!(models("claude"), claude);
        assert!(remove_model(&dir, "claude", "claude-next-9").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_model_a_cli_reports_is_read_from_its_init_line_or_header() {
        let stream = "{\"type\":\"system\",\"subtype\":\"init\",\"model\":\"claude-opus-5-6\"}\n{\"type\":\"result\",\"result\":\"OK\"}\n";
        assert_eq!(reported_model(stream, ""), Some("claude-opus-5-6".into()));
        let header = "OpenAI Codex v0.179.0\n--------\nworkdir: C:\\x\nmodel: gpt-6.2-sol\nprovider: openai\n";
        assert_eq!(reported_model("OK", header), Some("gpt-6.2-sol".into()));
        assert_eq!(reported_model("OK", ""), None);
        // 셸에 들어갈 수 없는 값은 모델로 보지 않는다.
        assert_eq!(reported_model("{\"type\":\"system\",\"subtype\":\"init\",\"model\":\"a;calc\"}", ""), None);
        assert_eq!(reported_model("OK", "model: --yolo"), None);
    }

    #[tokio::test]
    async fn a_call_returns_the_model_its_cli_reported() {
        let init = "node -e \"console.log(JSON.stringify({type:'system',subtype:'init',model:'claude-opus-5-6'}));console.log(JSON.stringify({type:'result',result:'OK'}))\"";
        let (answer, model) = spec(init, OutputKind::Stream).complete_reported("x", &[], &|_, _| {}).await.unwrap();
        assert_eq!((answer.as_str(), model.as_deref()), ("OK", Some("claude-opus-5-6")));
        let header = "node -e \"console.error('model: gpt-6.2-sol');console.log('OK')\"";
        let (_, model) = spec(header, OutputKind::Text).complete_reported("x", &[], &|_, _| {}).await.unwrap();
        assert_eq!(model.as_deref(), Some("gpt-6.2-sol"));
        let (_, model) = spec(ECHO, OutputKind::Text).complete_reported("x", &[], &|_, _| {}).await.unwrap();
        assert_eq!(model, None);
    }

    #[test]
    fn a_checked_default_model_missing_from_the_list_is_added_first_and_only_when_no_model_was_chosen() {
        let dir = std::env::temp_dir().join(format!("nexus-adopt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let project = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../engines.toml")).unwrap();
        std::fs::write(dir.join("engines.toml"), &project).unwrap();
        let engine = |id: &str| load_engines(&dir).unwrap().into_iter().find(|e| e.id == id).unwrap();
        let ids = |id: &str| engine(id).models.into_iter().map(|m| m.id).collect::<Vec<_>>();
        let (claude, codex) = (ids("claude"), ids("codex"));
        let checked = |model: &str, listed: bool| EngineCheck {
            installed: true,
            version: None,
            ok: true,
            duration_ms: 1,
            error_kind: None,
            error: None,
            model: Some(model.into()),
            model_listed: Some(listed),
            added_model: None,
            model_error: None,
        };

        let mut chosen = checked("claude-next-9", false);
        adopt_checked_model(&dir, &engine("claude"), true, &mut chosen);
        assert_eq!((ids("claude"), chosen.added_model), (claude.clone(), None), "고른 모델의 점검은 목록을 바꾸지 않는다");

        let mut listed = checked(&claude[0], true);
        adopt_checked_model(&dir, &engine("claude"), false, &mut listed);
        assert_eq!(ids("claude"), claude, "이미 있는 모델은 다시 더하지 않는다");

        let mut fresh = checked("claude-next-9", false);
        adopt_checked_model(&dir, &engine("claude"), false, &mut fresh);
        assert_eq!(fresh.added_model.as_deref(), Some("claude-next-9"));
        assert_eq!(fresh.model_listed, Some(true));
        assert_eq!(ids("claude"), [vec!["claude-next-9".to_string()], claude.clone()].concat(), "새 모델은 목록 맨 앞에 온다");
        assert_eq!(ids("codex"), codex, "다른 엔진의 목록은 그대로다");
        let text = std::fs::read_to_string(dir.join("engines.toml")).unwrap();
        for line in project.lines() {
            assert!(text.contains(line.trim_end()), "주석과 설정이 남아야 한다: {line}");
        }

        let mut codex_new = checked("gpt-next", false);
        adopt_checked_model(&dir, &engine("codex"), false, &mut codex_new);
        assert_eq!(ids("codex"), [vec!["gpt-next".to_string()], codex].concat());
        assert_eq!(ids("claude")[0], "claude-next-9");
        let _ = std::fs::remove_dir_all(&dir);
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
