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
use crate::hooks::{kill_tree, own_group, read_capped, shell, TreeGuard};

/// 엔진 답에서 남겨 둘 최대 크기(바이트). 정상적인 답은 이보다 훨씬 작다.
const ENGINE_OUTPUT_LIMIT: usize = 16 * 1024 * 1024;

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
                if !id.chars().all(|c| c.is_ascii_alphanumeric() || "._-[]:".contains(c)) {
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
    /// 명령을 실행해 `input` 을 표준 입력으로 주고 표준 출력을 돌려준다. 실패와 시간 초과는 오류로 돌려준다.
    async fn run(&self, command: &str, input: Vec<u8>) -> Result<String> {
        let hint = self.spec.login_hint.clone().unwrap_or_default();
        let mut child = own_group(&mut shell(command))
            .current_dir(&self.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| anyhow!("'{}' 을(를) 실행하지 못했습니다: {e}. {hint}", self.spec.id))?;
        let pid = child.id();
        // 중단 요청으로 이 호출을 버리면 셸 아래의 CLI 까지 끝낸다. 셸만 죽으면 CLI 가 남아 구독 사용량을 쓴다.
        let guard = TreeGuard::new(pid);
        let mut stdin = child.stdin.take().expect("stdin piped");
        let stdout = child.stdout.take().expect("stdout piped");
        let stderr = child.stderr.take().expect("stderr piped");
        let work = async {
            let write = async {
                let _ = stdin.write_all(&input).await;
                let _ = stdin.shutdown().await;
                drop(stdin);
            };
            let (_, out, err, status) =
                tokio::join!(write, read_capped(stdout, ENGINE_OUTPUT_LIMIT), read_capped(stderr, ENGINE_OUTPUT_LIMIT), child.wait());
            (status, String::from_utf8_lossy(&out).into_owned(), String::from_utf8_lossy(&err).into_owned())
        };
        let (status, out, err) = match tokio::time::timeout(Duration::from_millis(self.spec.timeout_ms), work).await {
            Ok(r) => {
                guard.finished();
                r
            }
            Err(_) => {
                guard.finished();
                kill_tree(pid).await;
                bail!("엔진이 {}초 안에 답하지 않아 중단했습니다", self.spec.timeout_ms / 1000);
            }
        };
        let ok = status.map(|s| s.success()).unwrap_or(false);
        if !ok {
            let detail = error_detail(if err.trim().is_empty() { &out } else { &err });
            bail!("엔진 호출이 실패했습니다.\n{detail}\n{hint}");
        }
        Ok(out)
    }
}

#[async_trait]
impl ChatModel for CliModel {
    fn name(&self) -> &str {
        &self.spec.name
    }

    async fn complete(&self, prompt: &str) -> Result<String> {
        let hint = self.spec.login_hint.clone().unwrap_or_default();
        let out = self.run(&self.spec.command, prompt.as_bytes().to_vec()).await?;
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

    fn media_kinds(&self) -> Vec<Kind> {
        self.spec.attachments.as_ref().map(|a| a.kinds.clone()).unwrap_or_default()
    }

    async fn complete_with(&self, prompt: &str, media: &[MediaInput]) -> Result<String> {
        if media.is_empty() {
            return self.complete(prompt).await;
        }
        let hint = self.spec.login_hint.clone().unwrap_or_default();
        let Some(spec) = &self.spec.attachments else { bail!("이 엔진은 이미지나 문서를 받을 수 없습니다. 글 파일만 넘길 수 있습니다") };
        if let Some(bad) = media.iter().find(|m| !spec.kinds.contains(&m.kind)) {
            bail!("{} 은(는) {} 을(를) 받을 수 없습니다", self.spec.name, bad.kind.label());
        }
        let MediaMode::Messages = spec.mode;
        let out = self.run(&spec.command, messages_input(prompt, media)).await?;
        // 출력은 한 줄에 JSON 하나씩이다. 마지막 `result` 줄이 답이다.
        let result = out
            .lines()
            .rev()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
            .find(|v| v.get("type").and_then(|t| t.as_str()) == Some("result"))
            .ok_or_else(|| anyhow!("엔진 출력에서 답을 찾지 못했습니다: {}", tail(&out, 300)))?;
        if result.get("is_error").and_then(|v| v.as_bool()) == Some(true) {
            bail!("엔진이 오류를 돌려줬습니다: {}\n{hint}", tail(&result.to_string(), 400));
        }
        result
            .get("result")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .ok_or_else(|| anyhow!("엔진 출력에 답이 없습니다"))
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
    fn project_engines_offer_five_to_seven_models_each() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let engines = load_engines(&root).unwrap();
        assert!(!engines.is_empty());
        for engine in engines {
            let count = engine.model_choices().len();
            assert!((5..=7).contains(&count), "{}: 모델 {count}개", engine.id);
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
