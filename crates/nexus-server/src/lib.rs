//! NexusForge API 서버. Studio 정적 파일과 실행 API(SSE 포함)를 한 포트에서 제공한다.
//! 웹 서버 바이너리와 데스크톱 앱이 같은 `serve` 를 쓴다.

pub mod cli;
mod control;
mod csp;
mod remote;
mod remote_admin;
mod tools;
mod work;

use std::collections::HashMap;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::IntoResponse;
use nexus_core::attachments::{self, Kind};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::stream::{self, Stream, StreamExt};
use nexus_core::brief::{load_briefs, BRIEF_LIMIT};
use nexus_core::chat::ChatSession;
use nexus_core::config::HarnessConfig;
use nexus_core::engine::{Engine, Run};
use nexus_core::engines::{is_available, load_engines, ChatModel as _, CliModel};
use nexus_core::folders;
use nexus_core::generator::{self, GenerateRequest};
use nexus_core::guardrails;
use nexus_core::history;
use nexus_core::images;
use nexus_core::insights::{self, ProposalStore};
use nexus_core::model::{Actor, EventBody, RunStatus};
use nexus_core::repo::{self, RepoLink};
use nexus_core::preview::PreviewServer;
use nexus_core::provider::{AgentProvider, LlmProvider, SimulatedProvider};
use nexus_core::reference;
use nexus_core::sandbox;
use nexus_core::skills::SkillRegistry;
use nexus_core::snapshot::{RunKind, RunSettings, RunSnapshot};
use nexus_core::sop::load_sops;
use nexus_core::templates::load_templates;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_stream::wrappers::BroadcastStream;
use axum::http::{header, HeaderValue, Method};
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};

pub use control::{Control, Notice, Notifier};

#[derive(Debug, Clone)]
pub struct AppConfig {
    /// SOP·스킬·harness.toml 이 있는 폴더
    pub root: PathBuf,
    /// 실행 기록(작업공간, 체크포인트, 감사 로그)이 쌓이는 폴더
    pub data: PathBuf,
    /// Studio 정적 빌드 폴더
    pub studio: PathBuf,
    /// 시뮬레이션 이벤트 간격(ms)
    pub pace_ms: u64,
}

struct AppState {
    cfg: AppConfig,
    runs: Mutex<HashMap<String, Arc<Run>>>,
    chats: Mutex<HashMap<String, Arc<ChatSession>>>,
    /// SOP 실행을 재개할 때 다시 쓰는 엔진·SOP·목표. 시작할 때 고정한 것을 그대로 쓴다.
    sop_runs: Mutex<HashMap<String, SopRun>>,
    /// 이미지 정의 id → 진행 중이거나 끝난 이미지 빌드. 서버를 다시 시작하면 잊는다(만든 이미지는 Docker 에 남는다).
    builds: Mutex<HashMap<String, ImageBuild>>,
    /// 사람이 봐야 할 일을 알릴 곳(데스크톱 앱의 OS 알림). 웹 서버에는 없고, 브라우저가 스스로 알린다.
    notifier: Option<Notifier>,
    /// 사람이 띄운 미리보기 서버. 실행마다 하나. 띄우는 동안 같은 실행의 미리보기를 또 띄우지 않게 잠근 채 띄운다.
    previews: tokio::sync::Mutex<HashMap<String, Arc<PreviewServer>>>,
    /// 원격 창구(`remote.toml`). 웹 서버 실행 파일이 `build_all` 로 열 때만 있다.
    remote: Option<remote::Remote>,
    /// `remote.toml` 이 켜져 있지만 원격 창구를 열 수 없었던 이유(`Built::remote_error` 와 같다). 관리 화면이 보여 준다.
    remote_error: Option<String>,
    /// 참이 되면 공개 리스너가 닫힌다(`Control::shutdown`).
    closing: tokio::sync::watch::Sender<bool>,
}

/// 지난 실행 목록에서 돌려주는 최대 개수(고정한 실행은 따로 더한다)
const HISTORY_LIMIT: usize = 300;

/// 실행을 서버의 기억에 넣는다.
fn remember_run(state: &Shared, runs: &mut HashMap<String, Arc<Run>>, run: &Arc<Run>) {
    if let Some(notifier) = &state.notifier {
        control::watch(notifier.clone(), run);
    }
    runs.insert(run.id.clone(), run.clone());
}

/// Studio 의 "이미지 만들기" 로 시작한 `docker build` 한 건
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ImageBuild {
    /// running, done, failed
    state: &'static str,
    /// 로그의 마지막 줄들
    log: std::collections::VecDeque<String>,
    error: Option<String>,
}

/// 빌드 로그를 몇 줄까지 기억할지
const BUILD_LOG_LINES: usize = 200;

#[derive(Clone)]
struct SopRun {
    engine: Arc<Engine>,
    sop: nexus_core::model::Sop,
    goal: String,
}

type Shared = Arc<AppState>;
type ApiError = (StatusCode, Json<Value>);

fn api_error(status: StatusCode, message: impl ToString) -> ApiError {
    (status, Json(json!({ "error": message.to_string() })))
}

/// 개발용 Studio(next dev)의 출처. 디버그 빌드(또는 `NEXUS_DEV_ORIGIN=1`)에서만 허용한다.
const DEV_ORIGINS: [&str; 2] = ["http://localhost:3000", "http://127.0.0.1:3000"];

fn allow_dev_origins() -> bool {
    cfg!(debug_assertions) || std::env::var("NEXUS_DEV_ORIGIN").is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

fn valid_port(port: &str) -> bool {
    !port.is_empty() && port.chars().all(|c| c.is_ascii_digit())
}

/// `Host` 가 이 PC 를 가리키는 이름인가(포트는 무엇이든). 다른 이름이면 이 서버를 다른 사이트 주소로 부른 것이다.
fn is_local_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => {
            let Some((addr, after)) = rest.split_once(']') else { return false };
            if !after.is_empty() && !after.strip_prefix(':').is_some_and(valid_port) {
                return false;
            }
            addr
        }
        None => match host.rsplit_once(':') {
            Some((name, port)) if valid_port(port) => name,
            Some(_) => return false,
            None => host,
        },
    };
    matches!(name.to_ascii_lowercase().as_str(), "127.0.0.1" | "localhost" | "::1")
}

/// 이 요청을 받아도 되는가. 받을 수 없으면 이유를 돌려준다.
/// 로컬 API 는 파일을 쓰고 명령을 실행한다. 127.0.0.1 에만 열려 있어도, 사용자가 연 다른 웹사이트가
/// 브라우저를 시켜 부를 수 있다: 자기 도메인을 127.0.0.1 로 바꿔 가리키거나(DNS rebinding),
/// 본문 없는 POST 를 보내는(CSRF) 방법이다. `Host` 와 `Origin` 으로 둘을 막는다.
fn request_allowed(headers: &axum::http::HeaderMap) -> Result<(), &'static str> {
    let text = |name: header::HeaderName| headers.get(name).and_then(|v| v.to_str().ok());
    let host = text(header::HOST).ok_or("Host 헤더가 없습니다")?;
    if !is_local_host(host) {
        return Err("이 서버는 127.0.0.1, localhost 주소로만 부를 수 있습니다");
    }
    // 브라우저는 다른 출처에서 보내는 요청에 Origin 을 붙인다. 붙어 있으면 이 서버 자신이거나 개발용 Studio 여야 한다.
    if let Some(origin) = text(header::ORIGIN) {
        let same = origin.strip_prefix("http://").is_some_and(|rest| rest.eq_ignore_ascii_case(host));
        let dev = allow_dev_origins() && DEV_ORIGINS.contains(&origin);
        if !same && !dev {
            return Err("다른 웹사이트에서 온 요청은 받지 않습니다");
        }
    } else if headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()).is_some_and(|site| site == "cross-site") {
        return Err("다른 웹사이트에서 온 요청은 받지 않습니다");
    }
    Ok(())
}

async fn guard_local(request: axum::extract::Request, next: axum::middleware::Next) -> axum::response::Response {
    match request_allowed(request.headers()) {
        Ok(()) => next.run(request).await,
        Err(why) => api_error(StatusCode::FORBIDDEN, why).into_response(),
    }
}

/// SOP·스킬·하네스 설정을 매번 디스크에서 다시 읽는다. 파일을 추가하면 새로고침만으로 반영된다.
async fn bootstrap(State(state): State<Shared>) -> Result<Json<Value>, ApiError> {
    let root = &state.cfg.root;
    let fail = |e: anyhow::Error| api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
    let sops = load_sops(root).map_err(fail)?;
    let skills = SkillRegistry::load(root).map_err(fail)?;
    let harness = HarnessConfig::load(root).map_err(fail)?;
    let templates = load_templates(root).map_err(fail)?;
    let briefs = load_briefs(root).map_err(fail)?;
    let engines: Vec<Value> = load_engines(root)
        .map_err(fail)?
        .iter()
        .map(|e| {
            json!({
                "id": e.id,
                "name": e.name,
                "description": e.description,
                "loginHint": e.login_hint,
                "available": is_available(e),
                // 이 엔진이 글과 함께 받는 자료 종류(image, pdf). 글 파일은 엔진과 무관하게 받는다.
                "attachments": e.attachments.as_ref().map(|a| a.kinds.clone()).unwrap_or_default(),
                // 고를 수 있는 모델. 고르지 않으면 CLI 의 기본 모델을 쓴다.
                "models": e.model_choices(),
                // 모델 옵션이 있어 모델을 추가할 수 있는지
                "modelArg": e.model_arg.is_some(),
            })
        })
        .collect();
    Ok(Json(json!({
        "engines": engines,
        "version": env!("CARGO_PKG_VERSION"),
        "provider": "simulated",
        // 데스크톱 앱이면 OS 알림은 앱이 띄운다. 화면이 브라우저 알림을 따로 요청하지 않는다.
        "desktop": state.notifier.is_some(),
        "sops": sops,
        "skills": skills.meta(),
        "harness": harness,
        "harnessPresets": templates,
        "briefTemplates": briefs,
        // 원격 접속이 켜졌는지와 MCP 주소(화면의 "원격 접속" 버튼)
        "remote": remote_admin::summary(&state),
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartRun {
    sop_id: String,
    goal: String,
    /// 이 실행에만 적용할 하네스 설정(TOML). 하네스 생성기의 결과를 그대로 넘긴다. 없으면 프로젝트의 harness.toml.
    #[serde(default)]
    harness_toml: Option<String>,
    #[serde(default)]
    engine: Option<String>,
    /// 엔진에서 쓸 모델(`engines.toml` 의 `[[engine.model]]` id). 없으면 CLI 의 기본 모델.
    #[serde(default)]
    model: Option<String>,
    /// 작업 대상인 기존 git 저장소 경로. 없으면 빈 작업 폴더에서 시작한다.
    #[serde(default)]
    repo_path: Option<String>,
    /// 에이전트가 참조할 문서 폴더. AI 엔진으로 실행할 때만 쓴다(시뮬레이션은 문서를 참조하지 않는다).
    #[serde(default)]
    reference_path: Option<String>,
    /// 이번 실행에서 뺄 단계 id. SOP 에 `optional: true` 로 적힌 단계만 뺄 수 있다.
    #[serde(default)]
    skip_steps: Vec<String>,
    /// 목표에 붙인 자료(이미지, PDF, 글 파일). AI 엔진으로 실행할 때만 쓴다. 모든 단계의 에이전트가 함께 본다.
    #[serde(default)]
    attachments: Vec<Upload>,
}

/// 참조 문서 폴더를 훑어, 실행에 연결할 폴더와 요약을 만든다. 경로가 비어 있으면 None.
/// 폴더가 없으면 400 이다. 실행을 만들기 전에 불러, 잘못된 경로로는 실행이 생기지 않게 한다.
async fn inspect_reference(
    path: Option<&str>,
    config: &HarnessConfig,
    media_kinds: &[Kind],
) -> Result<Option<(PathBuf, reference::Prepared)>, ApiError> {
    let Some(path) = path.map(str::trim).filter(|p| !p.is_empty()) else { return Ok(None) };
    let folder = PathBuf::from(path);
    let index = {
        let (folder, config) = (folder.clone(), config.clone());
        tokio::task::spawn_blocking(move || reference::scan(&folder, &config))
            .await
            .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?
            .map_err(|e| api_error(StatusCode::BAD_REQUEST, format!("{e:#}")))?
    };
    Ok(Some((folder, reference::prepare(index, media_kinds).await)))
}

#[derive(Deserialize)]
struct ReferenceCheck {
    path: String,
    /// 이 엔진이 PDF·이미지를 받는지까지 따져 알려 준다. 없으면 글만 받는 엔진으로 본다.
    #[serde(default)]
    engine: Option<String>,
}

/// 참조 문서 폴더를 시작하기 전에 확인한다: 항상 참조와 필요 시 참조가 몇 개인지, `항상` 폴더에서 옮겨질 문서와
/// 제외될 문서가 무엇인지. 사용자가 고른 폴더에 한해 옮겨질·제외될 문서의 이름을 돌려주고, 내용은 돌려주지 않는다.
async fn reference_check(State(state): State<Shared>, Json(req): Json<ReferenceCheck>) -> Result<Json<Value>, ApiError> {
    let root = state.cfg.root.clone();
    let bad = |e: anyhow::Error| api_error(StatusCode::BAD_REQUEST, format!("{e:#}"));
    let kinds = match req.engine.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => load_engines(&root)
            .map_err(bad)?
            .into_iter()
            .find(|e| e.id == id)
            .map(|spec| CliModel { spec, cwd: PathBuf::new() }.media_kinds())
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let config = HarnessConfig::load(&root).map_err(bad)?;
    if req.path.trim().is_empty() {
        return Err(api_error(StatusCode::BAD_REQUEST, "참조 문서 폴더 경로를 입력하세요"));
    }
    let Some((_, prepared)) = inspect_reference(Some(&req.path), &config, &kinds).await? else {
        return Err(api_error(StatusCode::BAD_REQUEST, "참조 문서 폴더 경로를 입력하세요"));
    };
    let summary = prepared.summary();
    Ok(Json(json!({
        "always": summary.always.len(),
        "onDemand": summary.on_demand,
        "alwaysChars": summary.always_chars,
        "limit": reference::ALWAYS_CHARS,
        "demoted": summary.demoted,
        "skipped": summary.skipped,
        "skippedMore": summary.skipped_more,
    })))
}

/// 실행을 만든다. 저장소 경로가 있으면 그 저장소를 작업 폴더로 꺼내고, 하네스에 `.git` 보호 규칙을 더한다.
async fn create_run(
    state: &Shared,
    sop_id: &str,
    repo_path: Option<&std::path::Path>,
    config: &mut HarnessConfig,
) -> Result<Arc<Run>, ApiError> {
    let Some(path) = repo_path else {
        return Run::new(sop_id, &state.cfg.data).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e));
    };
    repo::harden(config);
    let (sop_id, data, source) = (sop_id.to_string(), state.cfg.data.clone(), path.to_path_buf());
    tokio::task::spawn_blocking(move || Run::with_repo(&sop_id, &data, &source))
        .await
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, format!("{e:#}")))
}

/// 요청에 적힌 경로(앞뒤 공백을 뺀 것). 비어 있으면 None.
fn given_path(path: Option<&str>) -> Option<PathBuf> {
    path.map(str::trim).filter(|p| !p.is_empty()).map(PathBuf::from)
}

/// SOP 실행을 시작하는 데 필요한 것. HTTP 형식과 무관하다. 로컬 `start_run` 과 원격 `start_sop` 이 함께 쓴다.
pub(crate) struct SopStart {
    pub sop_id: String,
    pub goal: String,
    /// 이 실행에 쓸 하네스. None 이면 루트의 harness.toml.
    pub harness: Option<HarnessConfig>,
    /// 실행 기록에 남길 하네스 이름("project", "generated", 프리셋 id)
    pub harness_name: String,
    /// AI 엔진 id. None 이면 시뮬레이션 에이전트.
    pub engine: Option<String>,
    pub model: Option<String>,
    /// 작업 대상인 기존 git 저장소. None 이면 빈 작업 폴더.
    pub repo_path: Option<PathBuf>,
    pub reference_path: Option<String>,
    pub skip_steps: Vec<String>,
    pub attachments: Vec<Upload>,
    /// 원격으로 시작한 계정. 로컬에서 시작하면 None.
    pub requested_by: Option<Actor>,
}

async fn start_run(State(state): State<Shared>, Json(req): Json<StartRun>) -> Result<Json<Value>, ApiError> {
    let bad = |e: anyhow::Error| api_error(StatusCode::BAD_REQUEST, format!("{e:#}"));
    let (harness_name, harness) = match req.harness_toml.as_deref().filter(|t| !t.trim().is_empty()) {
        Some(text) => ("generated", Some(HarnessConfig::parse(text).map_err(bad)?)),
        None => ("project", None),
    };
    let run = begin_sop(&state, SopStart {
        sop_id: req.sop_id,
        goal: req.goal,
        harness,
        harness_name: harness_name.to_string(),
        engine: req.engine,
        model: req.model,
        repo_path: given_path(req.repo_path.as_deref()),
        reference_path: req.reference_path,
        skip_steps: req.skip_steps,
        attachments: req.attachments,
        requested_by: None,
    })
    .await?;
    Ok(Json(json!({ "runId": run.id, "repo": run.repo() })))
}

/// SOP 실행을 만들어 시작한다. 실행 설정 스냅샷(요청자 포함)을 남긴 뒤 엔진을 띄우고 바로 돌아온다.
pub(crate) async fn begin_sop(state: &Shared, start: SopStart) -> Result<Arc<Run>, ApiError> {
    let root = state.cfg.root.clone();
    let bad = |e: anyhow::Error| api_error(StatusCode::BAD_REQUEST, format!("{e:#}"));
    let mut sop = load_sops(&root)
        .map_err(bad)?
        .into_iter()
        .find(|s| s.id == start.sop_id)
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, format!("SOP '{}' 을(를) 찾을 수 없습니다", start.sop_id)))?;
    if sop.interactive {
        return Err(api_error(StatusCode::BAD_REQUEST, "대화형 SOP 는 대화창에서 시작하세요"));
    }
    // 사람이 뺀 단계는 SOP 에 적어 실행 설정 스냅샷과 함께 고정한다. optional 이 아닌 단계는 뺄 수 없다.
    let mut skip: Vec<String> = Vec::new();
    for id in start.skip_steps.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if !skip.iter().any(|s| s == id) {
            skip.push(id.to_string());
        }
    }
    sop.skip = skip;
    nexus_core::sop::validate(&sop).map_err(bad)?;
    let goal = start.goal.trim().to_string();
    if goal.is_empty() {
        return Err(api_error(StatusCode::BAD_REQUEST, "목표를 입력하세요"));
    }
    too_long(&goal)?;
    let harness_name = start.harness_name;
    let mut config = match start.harness {
        Some(config) => config,
        None => HarnessConfig::load(&root).map_err(bad)?,
    };
    // 엔진이 받는 자료 종류. 시뮬레이션이면 None 이고 참조 문서를 연결하지 않는다.
    let (provider, media_kinds): (Arc<dyn AgentProvider>, Option<Vec<Kind>>) = if let Some(id) = start.engine.as_deref() {
        let spec = load_engines(&root).map_err(bad)?.into_iter().find(|e| e.id == id)
            .ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "등록되지 않은 AI 엔진입니다"))?
            .with_model(start.model.as_deref())
            .map_err(bad)?;
        if !is_available(&spec) {
            return Err(api_error(StatusCode::BAD_REQUEST, "선택한 AI 엔진 CLI를 찾을 수 없습니다"));
        }
        let cwd = state.cfg.data.join("engine-cwd");
        std::fs::create_dir_all(&cwd).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let model = Arc::new(CliModel { spec, cwd });
        let kinds = model.media_kinds();
        (Arc::new(LlmProvider(model)), Some(kinds))
    } else { (Arc::new(SimulatedProvider::new(&root)), None) };
    let skills = SkillRegistry::load(&root).map_err(bad)?;
    let uploads = match &media_kinds {
        Some(kinds) => work::decode_uploads(start.attachments, kinds)?,
        None if start.attachments.is_empty() => Vec::new(),
        None => return Err(api_error(StatusCode::BAD_REQUEST, "시뮬레이션 에이전트는 붙인 자료를 보지 않습니다. AI 엔진을 고르거나 자료를 빼세요")),
    };
    let reference = match &media_kinds {
        Some(kinds) => inspect_reference(start.reference_path.as_deref(), &config, kinds).await?,
        None => None,
    };
    // 스냅샷에는 사용자가 고른 하네스를 그대로 남긴다(저장소 보호 규칙은 다시 만들 때 더한다).
    let chosen = config.clone();
    let run = create_run(state, &sop.id, start.repo_path.as_deref(), &mut config).await?;
    let attached = work::save_uploads(&attachments::Store::new(run.dir()), &uploads)
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    let requested_by = start.requested_by;
    let saved = save_snapshot(&run, RunSettings {
        kind: RunKind::Sop,
        engine: start.engine.clone(),
        model: start.model.as_deref().map(str::trim).filter(|m| !m.is_empty()).map(String::from),
        harness_name: harness_name.clone(),
        harness: chosen,
        sop: sop.clone(),
        goal: Some(goal.clone()),
        brief: None,
        skills: Some(skills.clone()),
    }, requested_by.clone());
    if let Err(e) = saved {
        discard_run(run).await;
        return Err(e);
    }
    if let Some((folder, prepared)) = &reference {
        run.attach_reference(folder, &prepared.summary());
    }
    let engine = Arc::new(Engine {
        harness_name,
        config,
        skills,
        provider,
        pace_ms: state.cfg.pace_ms,
    });
    remember_run(state, &mut state.runs.lock().unwrap(), &run);
    state.sop_runs.lock().unwrap().insert(run.id.clone(), SopRun { engine: engine.clone(), sop: sop.clone(), goal: goal.clone() });
    let started = run.clone();
    tokio::spawn(async move { engine.execute_by(started, sop, goal, attached, requested_by).await });
    Ok(run)
}

fn find_sop_run(state: &Shared, id: &str) -> Result<(Arc<Run>, SopRun), ApiError> {
    let run = find_run(state, id)?;
    let lookup = || state.sop_runs.lock().unwrap().get(id).cloned();
    if let Some(ctx) = lookup() {
        return Ok((run, ctx));
    }
    // 서버가 기억하지 못하는 실행이면 실행 설정 스냅샷으로 엔진을 다시 만든다.
    let cannot = |why: String| api_error(StatusCode::BAD_REQUEST, format!("이 실행은 이어서 실행할 수 없습니다: {why}"));
    ensure_live(state, &run).map_err(|e| cannot(format!("{e:#}")))?;
    let ctx = lookup().ok_or_else(|| cannot("SOP 실행이 아닙니다".into()))?;
    Ok((run, ctx))
}

/// 실행 설정 스냅샷을 실행 기록 폴더에 남긴다. 로컬 실행은 남기지 못해도 시작한다
/// (그 실행은 서버를 다시 시작한 뒤에 읽기 전용으로만 열린다). 요청자는 원격으로 시작한 실행에만 있다.
/// 원격 실행은 스냅샷이 누구의 실행인지의 근거이므로, 남기지 못하면 오류이고 부르는 쪽이 실행을 지운다.
fn save_snapshot(run: &Run, settings: RunSettings, requested_by: Option<Actor>) -> Result<(), ApiError> {
    let remote = requested_by.is_some();
    match RunSnapshot::new(settings).and_then(|snapshot| snapshot.with_requester(requested_by).save(run.dir())) {
        Ok(()) => Ok(()),
        Err(e) => {
            eprintln!("실행 {} 의 설정 스냅샷을 남기지 못했습니다: {e:#}", run.id);
            if remote {
                Err(api_error(StatusCode::INTERNAL_SERVER_ERROR, "실행 설정을 남기지 못해 시작하지 않았습니다. 이 PC 의 운영자에게 알려 주세요"))
            } else {
                Ok(())
            }
        }
    }
}

/// 시작하다 그만둔 실행을 지운다(작업 폴더, 저장소 worktree). 결과 브랜치는 아직 없다.
async fn discard_run(run: Arc<Run>) {
    let id = run.id.clone();
    let removed = tokio::task::spawn_blocking(move || run.remove()).await;
    if !matches!(removed, Ok(Ok(()))) {
        eprintln!("시작하지 못한 실행 {id} 의 기록을 지우지 못했습니다");
    }
}

/// 스냅샷에 적힌 엔진 id 와 모델로 엔진 CLI 어댑터를 다시 만든다. 호출 명령은 지금의 `engines.toml` 에서 읽는다.
fn cli_model(state: &Shared, engine: &str, model: Option<&str>) -> anyhow::Result<Arc<CliModel>> {
    let spec = load_engines(&state.cfg.root)?
        .into_iter()
        .find(|e| e.id == engine)
        .ok_or_else(|| anyhow::anyhow!("AI 엔진 '{engine}' 이(가) engines.toml 에 없습니다"))?
        .with_model(model)?;
    if !is_available(&spec) {
        anyhow::bail!("AI 엔진 '{engine}' 의 CLI 를 찾을 수 없습니다");
    }
    let cwd = state.cfg.data.join("engine-cwd");
    std::fs::create_dir_all(&cwd)?;
    Ok(Arc::new(CliModel { spec, cwd }))
}

/// 스냅샷의 엔진을 지금 이 PC 에서 다시 만들 수 있는지. 지난 실행 목록의 `live` 를 정하는 데 쓴다.
fn engine_usable(engines: &[nexus_core::engines::EngineSpec], snapshot: &RunSnapshot) -> bool {
    match snapshot.settings.engine.as_deref() {
        // 시뮬레이션 에이전트는 엔진 CLI 가 필요 없다.
        None => snapshot.settings.kind == RunKind::Sop,
        Some(id) => engines.iter().any(|e| e.id == id && is_available(e)),
    }
}

/// 디스크에서 다시 연 실행을 이어서 쓸 수 있게 만든다: 실행 설정 스냅샷으로 SOP 엔진이나 대화 세션을 다시 만들어
/// 등록한다. 이미 등록돼 있으면 아무것도 하지 않는다. 스냅샷이 없거나 엔진을 쓸 수 없으면 오류이고,
/// 그 실행은 읽기 전용으로 남는다.
/// 서버가 꺼지면서 끝나지 못한 실행은 이때 "멈춤"(대화는 "지시 실패")으로 기록을 마무리한다.
fn ensure_live(state: &Shared, run: &Arc<Run>) -> anyhow::Result<()> {
    if state.sop_runs.lock().unwrap().contains_key(&run.id) || state.chats.lock().unwrap().contains_key(&run.id) {
        return Ok(());
    }
    let snapshot = RunSnapshot::load(run.dir())?;
    let settings = snapshot.settings;
    if settings.sop.id != run.sop_id {
        anyhow::bail!("실행 설정 스냅샷의 SOP 가 실행 기록과 다릅니다");
    }
    let root = &state.cfg.root;
    let mut config = settings.harness;
    if run.repo().is_some() {
        repo::harden(&mut config);
    }
    // 시작할 때 고정한 스킬을 쓴다. 고정하기 전에 만든 실행이면 지금의 스킬 파일을 읽는다.
    let skills = match settings.skills {
        Some(pinned) => pinned,
        None => SkillRegistry::load(root)?,
    };
    match settings.kind {
        RunKind::Sop => {
            let provider: Arc<dyn AgentProvider> = match settings.engine.as_deref() {
                Some(id) => Arc::new(LlmProvider(cli_model(state, id, settings.model.as_deref())?)),
                None => Arc::new(SimulatedProvider::new(root)),
            };
            let goal = settings.goal.ok_or_else(|| anyhow::anyhow!("실행 설정 스냅샷에 목표가 없습니다"))?;
            let engine = Arc::new(Engine {
                harness_name: settings.harness_name,
                config,
                skills,
                provider,
                pace_ms: state.cfg.pace_ms,
            });
            let mut sop_runs = state.sop_runs.lock().unwrap();
            if !sop_runs.contains_key(&run.id) {
                run.mark_interrupted(&settings.sop);
                sop_runs.insert(run.id.clone(), SopRun { engine, sop: settings.sop, goal });
            }
        }
        RunKind::Chat => {
            let engine = settings.engine.ok_or_else(|| anyhow::anyhow!("실행 설정 스냅샷에 엔진이 없습니다"))?;
            let model = cli_model(state, &engine, settings.model.as_deref())?;
            let mut chats = state.chats.lock().unwrap();
            if !chats.contains_key(&run.id) {
                let session =
                    ChatSession::restore(run.clone(), &settings.sop, model, config, skills, &state.cfg.data, settings.brief.as_deref())?;
                chats.insert(run.id.clone(), session);
            }
        }
    }
    Ok(())
}

/// 지난 실행 목록(최근 것부터). `live` 는 이어서 쓸 수 있는 실행이다: 이 서버가 아직 기억하고 있거나,
/// 실행 설정 스냅샷이 남아 있어 다시 만들 수 있다. 대화는 계속 지시할 수 있고, SOP 실행은 중단·재개할 수 있다.
/// 그 밖의 실행(스냅샷을 남기기 전에 만든 실행, 엔진을 더 쓸 수 없는 실행)은 읽기 전용으로 열린다.
async fn list_runs(State(state): State<Shared>) -> Result<Json<Value>, ApiError> {
    let (data, root) = (state.cfg.data.clone(), state.cfg.root.clone());
    // 서버가 기억하지 못하는 실행은 실행 설정 스냅샷이 있고 그 엔진을 쓸 수 있으면 이어서 쓸 수 있다.
    let runs = tokio::task::spawn_blocking(move || {
        let engines = load_engines(&root).unwrap_or_default();
        history::list(&data, HISTORY_LIMIT)
            .into_iter()
            .map(|run| {
                let restorable = RunSnapshot::load(&data.join("runs").join(&run.id))
                    .is_ok_and(|snapshot| engine_usable(&engines, &snapshot));
                (run, restorable)
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let chats = state.chats.lock().unwrap();
    let sops = state.sop_runs.lock().unwrap();
    let runs: Vec<Value> = runs
        .into_iter()
        .map(|(mut run, restorable)| {
            let remembered = chats.contains_key(&run.id) || sops.contains_key(&run.id);
            // 서버가 꺼지면서 끝나지 못한 실행은 열 때 "멈춤"(대화는 지시 대기)으로 마무리된다. 목록에도 그렇게 보인다.
            if !remembered && restorable && run.status == "running" {
                run.status = if run.kind == "sop" { "stopped" } else { "idle" };
            }
            let mut value = json!(run);
            value["live"] = json!(remembered || restorable);
            value
        })
        .collect();
    Ok(Json(json!({ "runs": runs })))
}

/// 진행 중인 SOP 실행을 멈춘다. 엔진은 다음 안전한 지점에서 멈추고 `run.stopped` 를 남긴다.
async fn stop_run(State(state): State<Shared>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let (run, _) = find_sop_run(&state, &id)?;
    if run.request_stop() {
        Ok(Json(json!({ "ok": true })))
    } else {
        Err(api_error(StatusCode::CONFLICT, "진행 중인 실행이 아니거나 이미 중단을 요청했습니다"))
    }
}

/// 멈췄거나 실패한 SOP 실행을 끝내지 못한 단계부터 다시 시작한다. 같은 작업 폴더와 이벤트 기록을 이어 쓴다.
async fn resume_run(State(state): State<Shared>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    begin_resume(&state, &id, None)?;
    Ok(Json(json!({ "ok": true })))
}

/// 로컬 재개와 원격 승인 페이지의 "다시 시키기"가 함께 쓰는 재개. `by` 는 원격으로 재개한 계정이고, 로컬이면 None.
pub(crate) fn begin_resume(state: &Shared, id: &str, by: Option<Actor>) -> Result<(), ApiError> {
    let (run, ctx) = find_sop_run(state, id)?;
    let from = run.prepare_resume(&ctx.sop).map_err(|e| api_error(StatusCode::CONFLICT, e))?;
    tokio::spawn(async move { ctx.engine.resume_by(run, ctx.sop, ctx.goal, from, by).await });
    Ok(())
}

/// 이 서버가 기억하는 실행을 찾고, 없으면 디스크에 남은 지난 실행을 다시 연다.
/// 실행 설정 스냅샷이 있으면 이어서 쓸 수 있게 되살리고, 없으면 읽기 전용으로 남는다.
fn find_run(state: &Shared, id: &str) -> Result<Arc<Run>, ApiError> {
    let run = {
        let mut runs = state.runs.lock().unwrap();
        if let Some(run) = runs.get(id) {
            return Ok(run.clone());
        }
        let run = Run::open(&state.cfg.data, id).map_err(|e| api_error(StatusCode::NOT_FOUND, format!("{e:#}")))?;
        remember_run(state, &mut runs, &run);
        run
    };
    // 되살리지 못하면 읽기 전용이다. 사유는 재개하거나 지시할 때 알려 주고, 처음 열 때 서버 출력에도 남긴다
    // (스냅샷이 없는 예전 실행은 원래 읽기 전용이라 그때도 한 줄 남는다).
    if let Err(e) = ensure_live(state, &run) {
        eprintln!("실행 {} 을(를) 읽기 전용으로 엽니다: {e:#}", run.id);
    }
    Ok(run)
}

/// 실행을 시작할 때 고정한 설정: 엔진, 모델, 하네스 전문과 그 버전 식별자(해시).
/// 하네스는 실제로 적용한 규칙이다(저장소를 연결한 실행이면 `.git` 보호 규칙이 더해져 있다).
async fn run_config(State(state): State<Shared>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let run = find_run(&state, &id)?;
    let snapshot = RunSnapshot::load(run.dir()).map_err(|e| api_error(StatusCode::NOT_FOUND, format!("{e:#}")))?;
    let settings = snapshot.settings;
    let mut harness = settings.harness;
    if run.repo().is_some() {
        repo::harden(&mut harness);
    }
    Ok(Json(json!({
        "hash": snapshot.hash,
        "kind": settings.kind,
        "engine": settings.engine,
        "model": settings.model,
        "harnessName": settings.harness_name,
        "harness": harness,
        "sopId": settings.sop.id,
    })))
}

/// 실행 이벤트를 흘려보낸다. 이벤트마다 번호(`id`)를 붙여, 연결이 끊겼다 다시 붙은 화면이
/// `Last-Event-ID` 로 그 뒤의 이벤트만 이어받게 한다.
async fn run_events(
    State(state): State<Shared>,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let run = find_run(&state, &id)?;
    let after: u64 = headers.get("last-event-id").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    let (past, rx) = run.subscribe();
    let last = past.last().map(|e| e.seq).unwrap_or(0);
    // 화면이 느려 놓친 이벤트가 생기면(Lagged) 흐름을 끝낸다. 화면이 다시 붙으면서 기록에서 빠진 것을 이어받는다.
    // 조용히 건너뛰면 화면 상태가 기록과 어긋난 채로 남는다.
    // 엔진이 답하는 동안의 진행(`progress`)은 번호 없이 함께 보낸다. 기록이 아니므로 놓쳐도 되고, 이어받기에도 들지 않는다.
    enum Message {
        Event(Box<nexus_core::model::RunEvent>),
        Progress(nexus_core::model::Progress),
        Lost,
    }
    let progress = BroadcastStream::new(run.subscribe_progress())
        .filter_map(|r| futures::future::ready(r.ok().map(Message::Progress)));
    // 실행이 서버의 기억에서 사라지면(삭제, 대화로 바꾸기) 이벤트 흐름이 끝난다. 그때도 연결을 끝내 화면이 다시 붙게 한다.
    let events = BroadcastStream::new(rx)
        .map(|r| r.map_or(Message::Lost, |e| Message::Event(Box::new(e))))
        .chain(stream::once(futures::future::ready(Message::Lost)));
    drop(run);
    let live = stream::select(events, progress)
        .take_while(|m| futures::future::ready(!matches!(m, Message::Lost)))
        .filter(move |m| futures::future::ready(!matches!(m, Message::Event(e) if e.seq <= last)));
    let stream = stream::iter(past.into_iter().filter(move |e| e.seq > after).map(|e| Message::Event(Box::new(e)))).chain(live).map(|m| {
        Ok(match m {
            Message::Event(e) => Event::default().id(e.seq.to_string()).data(serde_json::to_string(&e).unwrap_or_default()),
            Message::Progress(p) => Event::default().event("progress").data(serde_json::to_string(&p).unwrap_or_default()),
            Message::Lost => Event::default().comment("end"),
        })
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Approval {
    step_id: String,
    approved: bool,
    /// 반려 사유. 재개하면 재작업 단계의 에이전트에게 전달된다.
    #[serde(default)]
    reason: Option<String>,
}

async fn approve(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(req): Json<Approval>,
) -> Result<Json<Value>, ApiError> {
    let run = find_run(&state, &id)?;
    answer_approval(&run, &req.step_id, req.approved, req.reason, None)?;
    Ok(Json(json!({ "ok": true })))
}

/// 반려 사유의 최대 글자 수
pub(crate) const REASON_LIMIT: usize = 2_000;

/// 로컬 승인과 원격 승인 페이지가 함께 쓰는 답하기. `by` 는 원격으로 답한 계정이고, 로컬이면 None.
pub(crate) fn answer_approval(run: &Run, step_id: &str, approved: bool, reason: Option<String>, by: Option<Actor>) -> Result<(), ApiError> {
    if reason.as_deref().is_some_and(|r| r.chars().count() > REASON_LIMIT) {
        return Err(api_error(StatusCode::BAD_REQUEST, "사유가 너무 깁니다. 2,000자 이하로 줄이세요"));
    }
    if run.resolve_approval_by(step_id, approved, reason, by) {
        Ok(())
    } else {
        Err(api_error(StatusCode::CONFLICT, "대기 중인 승인 요청이 없습니다"))
    }
}

#[derive(Deserialize)]
struct DetectRequest {
    path: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct FoldersRequest {
    /// 둘러볼 폴더의 전체 경로. 없으면 홈 폴더에서 시작한다.
    path: Option<String>,
}

/// 이 PC 의 폴더를 둘러본다(폴더 고르는 창용). 하위 폴더 이름과 git 저장소 여부만 돌려주고,
/// 파일 이름과 내용은 돌려주지 않는다.
async fn list_folders(Json(req): Json<FoldersRequest>) -> Result<Json<Value>, ApiError> {
    let path = req.path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).map(PathBuf::from);
    let listing = tokio::task::spawn_blocking(move || folders::list(path.as_deref()))
        .await
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!(listing)))
}

/// 연결하려는 저장소를 시작하기 전에 확인한다: 가져올 지점, 커밋되지 않은 변경 수, 감지한 스택과 맞는 하네스 프리셋.
/// 아무것도 바꾸지 않는다. 저장소가 아니거나 하위 폴더면 400 과 이유를 돌려준다.
async fn repo_inspect(State(state): State<Shared>, Json(req): Json<DetectRequest>) -> Result<Json<Value>, ApiError> {
    let dir = PathBuf::from(req.path.trim());
    let info = {
        let dir = dir.clone();
        tokio::task::spawn_blocking(move || repo::inspect(&dir))
            .await
            .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?
            .map_err(|e| api_error(StatusCode::BAD_REQUEST, format!("{e:#}")))?
    };
    let stacks = generator::detect_stacks(&dir);
    let presets = load_templates(&state.cfg.root).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    let matched: Vec<&str> = presets
        .iter()
        .filter(|p| p.stack.as_ref().is_some_and(|s| stacks.contains(s)))
        .map(|p| p.id.as_str())
        .collect();
    Ok(Json(json!({ "repo": info, "stacks": stacks, "presets": matched })))
}

/// 프로젝트 폴더의 스택을 감지하고, 맞는 프리셋 id 를 함께 돌려준다.
async fn harness_detect(State(state): State<Shared>, Json(req): Json<DetectRequest>) -> Result<Json<Value>, ApiError> {
    let dir = PathBuf::from(req.path.trim());
    if !dir.is_dir() {
        return Err(api_error(StatusCode::BAD_REQUEST, "폴더를 찾을 수 없습니다"));
    }
    let stacks = generator::detect_stacks(&dir);
    let presets = load_templates(&state.cfg.root).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    let matched: Vec<&str> = presets
        .iter()
        .filter(|p| p.stack.as_ref().is_some_and(|s| stacks.contains(s)))
        .map(|p| p.id.as_str())
        .collect();
    Ok(Json(json!({
        "stacks": stacks,
        "presets": matched,
        "hasHarness": dir.join("harness.toml").is_file(),
    })))
}

async fn harness_generate(State(state): State<Shared>, Json(req): Json<GenerateRequest>) -> Result<Json<Value>, ApiError> {
    let presets = load_templates(&state.cfg.root).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    let generated = generator::generate(&req, &presets).map_err(|e| api_error(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!(generated)))
}

#[derive(Deserialize)]
struct SaveRequest {
    path: String,
    toml: String,
    #[serde(default)]
    overwrite: bool,
}

async fn harness_save(Json(req): Json<SaveRequest>) -> Result<Json<Value>, ApiError> {
    let saved = generator::save(&PathBuf::from(req.path.trim()), &req.toml, req.overwrite)
        .map_err(|e| api_error(StatusCode::CONFLICT, format!("{e:#}")))?;
    Ok(Json(json!({ "path": saved.to_string_lossy() })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartChat {
    engine: String,
    /// 이 대화에만 적용할 하네스 설정(TOML). 없으면 프로젝트의 harness.toml.
    #[serde(default)]
    harness_toml: Option<String>,
    /// 작업 대상인 기존 git 저장소 경로. 없으면 빈 작업 폴더에서 시작한다.
    #[serde(default)]
    repo_path: Option<String>,
    /// 이 대화 내내 지킬 프로젝트 브리프(PRD, design stack, 아키텍처, 코딩 컨벤션).
    #[serde(default)]
    brief: Option<String>,
    /// 엔진에서 쓸 모델(`engines.toml` 의 `[[engine.model]]` id). 없으면 CLI 의 기본 모델.
    #[serde(default)]
    model: Option<String>,
    /// 에이전트가 참조할 문서 폴더. `항상` 폴더의 문서는 매번 싣고, 나머지는 필요할 때 읽게 한다.
    #[serde(default)]
    reference_path: Option<String>,
}

fn too_long(text: &str) -> Result<(), ApiError> {
    let length = text.chars().count();
    if length > BRIEF_LIMIT {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            format!("프로젝트 브리프가 너무 깁니다({length}자). {BRIEF_LIMIT}자 이하로 줄이세요"),
        ));
    }
    Ok(())
}

/// 대화 세션을 만든다. 세션마다 격리된 작업 폴더가 하나씩 생긴다.
async fn start_chat(State(state): State<Shared>, Json(req): Json<StartChat>) -> Result<Json<Value>, ApiError> {
    let bad = |e: anyhow::Error| api_error(StatusCode::BAD_REQUEST, format!("{e:#}"));
    let (harness_name, harness) = match req.harness_toml.as_deref().filter(|t| !t.trim().is_empty()) {
        Some(text) => ("generated", Some(HarnessConfig::parse(text).map_err(bad)?)),
        None => ("project", None),
    };
    let session = begin_chat(&state, ChatStart {
        engine: req.engine,
        model: req.model,
        harness,
        harness_name: harness_name.to_string(),
        repo_path: given_path(req.repo_path.as_deref()),
        brief: req.brief,
        reference_path: req.reference_path,
        requested_by: None,
    })
    .await?;
    Ok(Json(json!({
        "sessionId": session.run.id,
        "engine": session.engine_name(),
        "harness": harness_name,
        "workspace": session.run.workspace().to_string_lossy(),
        "repo": session.run.repo(),
    })))
}

/// 대화를 시작하는 데 필요한 것. HTTP 형식과 무관하다. 로컬 `start_chat` 과 원격 `start_chat` 이 함께 쓴다.
pub(crate) struct ChatStart {
    pub engine: String,
    pub model: Option<String>,
    /// 이 대화에 쓸 하네스. None 이면 루트의 harness.toml.
    pub harness: Option<HarnessConfig>,
    pub harness_name: String,
    pub repo_path: Option<PathBuf>,
    pub brief: Option<String>,
    pub reference_path: Option<String>,
    /// 원격으로 시작한 계정. 로컬에서 시작하면 None.
    pub requested_by: Option<Actor>,
}

/// 대화 세션을 만들어 서버의 기억에 넣는다. 지시는 받지 않은 채로 돌아온다.
pub(crate) async fn begin_chat(state: &Shared, start: ChatStart) -> Result<Arc<ChatSession>, ApiError> {
    let root = state.cfg.root.clone();
    let bad = |e: anyhow::Error| api_error(StatusCode::BAD_REQUEST, format!("{e:#}"));
    let sop = load_sops(&root)
        .map_err(bad)?
        .into_iter()
        .find(|s| s.interactive)
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "대화형 SOP(interactive: true)가 없습니다"))?;
    let spec = load_engines(&root)
        .map_err(bad)?
        .into_iter()
        .find(|e| e.id == start.engine)
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, format!("엔진 '{}' 을(를) 찾을 수 없습니다", start.engine)))?
        .with_model(start.model.as_deref())
        .map_err(bad)?;
    if !is_available(&spec) {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            format!("'{}' CLI 가 설치돼 있지 않습니다. {}", spec.id, spec.login_hint.clone().unwrap_or_default()),
        ));
    }
    let harness_name = start.harness_name;
    let mut config = match start.harness {
        Some(config) => config,
        None => HarnessConfig::load(&root).map_err(bad)?,
    };
    // 엔진 CLI 는 작업 폴더가 아닌 빈 폴더에서 실행해, 엔진이 작업 폴더를 직접 건드릴 여지를 없앤다.
    let engine_cwd = state.cfg.data.join("engine-cwd");
    std::fs::create_dir_all(&engine_cwd).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let model = Arc::new(CliModel { spec, cwd: engine_cwd });
    let skills = SkillRegistry::load(&root).map_err(bad)?;
    let brief = start.brief.as_deref().unwrap_or_default();
    too_long(brief)?;
    let reference = inspect_reference(start.reference_path.as_deref(), &config, &model.media_kinds()).await?;
    let chosen = config.clone();
    let run = create_run(state, &sop.id, start.repo_path.as_deref(), &mut config).await?;
    let saved = save_snapshot(&run, RunSettings {
        kind: RunKind::Chat,
        engine: Some(start.engine.clone()),
        model: start.model.as_deref().map(str::trim).filter(|m| !m.is_empty()).map(String::from),
        harness_name,
        harness: chosen,
        sop: sop.clone(),
        goal: None,
        brief: Some(brief.trim().to_string()).filter(|b| !b.is_empty()),
        skills: Some(skills.clone()),
    }, start.requested_by);
    if let Err(e) = saved {
        discard_run(run).await;
        return Err(e);
    }
    if let Some((folder, prepared)) = &reference {
        run.attach_reference(folder, &prepared.summary());
    }
    let session = ChatSession::with_run(run, &sop, model, config, skills, &state.cfg.data).map_err(bad)?;
    session.set_brief(brief);
    remember_run(state, &mut state.runs.lock().unwrap(), &session.run);
    state.chats.lock().unwrap().insert(session.run.id.clone(), session.clone());
    Ok(session)
}

fn find_chat(state: &Shared, id: &str) -> Result<Arc<ChatSession>, ApiError> {
    let lookup = || state.chats.lock().unwrap().get(id).cloned();
    if let Some(session) = lookup() {
        return Ok(session);
    }
    // 서버가 기억하지 못하는 대화면 실행 설정 스냅샷으로 세션을 다시 만든다.
    let run = find_run(state, id).map_err(|_| api_error(StatusCode::NOT_FOUND, "대화를 찾을 수 없습니다"))?;
    ensure_live(state, &run)
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, format!("이 대화는 이어서 지시할 수 없습니다: {e:#}")))?;
    lookup().ok_or_else(|| api_error(StatusCode::NOT_FOUND, "대화를 찾을 수 없습니다"))
}

#[derive(Deserialize)]
struct ChatMessage {
    #[serde(default)]
    text: String,
    /// 이 지시에 붙인 자료(이미지, PDF, 글 파일). 내용은 base64 로 온다.
    #[serde(default)]
    attachments: Vec<Upload>,
}

#[derive(Deserialize)]
struct Upload {
    name: String,
    data: String,
}

/// 자료를 붙인 지시의 요청 본문 한도. 자료 8개(PDF 20MB)와 base64 로 늘어나는 양을 받는다.
const MESSAGE_BODY_LIMIT: usize = 96 * 1024 * 1024;

async fn chat_message(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(req): Json<ChatMessage>,
) -> Result<Json<Value>, ApiError> {
    post_message(&state, &id, req.text, req.attachments, None).await?;
    Ok(Json(json!({ "ok": true })))
}

/// 대화에 지시를 보내고 처리를 띄운 뒤 바로 돌아온다. `by` 는 원격으로 지시한 계정이고, 로컬에서 지시하면 None.
/// 에이전트가 아직 앞선 지시를 처리하는 중이면 409 다.
pub(crate) async fn post_message(
    state: &Shared,
    id: &str,
    text: String,
    attachments: Vec<Upload>,
    by: Option<Actor>,
) -> Result<(), ApiError> {
    let session = find_chat(state, id)?;
    let text = text.trim().to_string();
    if text.is_empty() && attachments.is_empty() {
        return Err(api_error(StatusCode::BAD_REQUEST, "메시지를 입력하세요"));
    }
    // 턴을 시작하기 전에 모든 자료를 확인한다: 형식, 크기, 이미지·PDF 는 이 대화의 엔진이 받는지.
    let uploads = work::decode_uploads(attachments, &session.media_kinds())?;
    if !session.try_begin() {
        return Err(api_error(StatusCode::CONFLICT, "에이전트가 아직 작업 중입니다"));
    }
    let saved = match work::save_uploads(&session.attachment_store(), &uploads) {
        Ok(saved) => saved,
        Err(e) => {
            session.cancel_begin();
            return Err(api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")));
        }
    };
    tokio::spawn(session.run_turn_by(text, saved, by));
    Ok(())
}

/// 대화에 붙인 자료의 내용. 화면이 썸네일과 열어 보기에 쓴다. 보관할 때 정한 이름으로만 읽는다.
async fn run_attachment(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Query(q): Query<AttachmentQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let run = find_run(&state, &id)?;
    let data = attachments::Store::new(run.dir())
        .read(&q.name)
        .map_err(|e| api_error(StatusCode::NOT_FOUND, format!("{e:#}")))?;
    // 형식은 내용으로 다시 판정한다. 글은 브라우저가 HTML 로 해석하지 않게 text/plain 으로만 내보낸다.
    let content_type = match attachments::classify(&data) {
        Some((attachments::Kind::Text, _)) | None => "text/plain; charset=utf-8",
        Some((_, media_type)) => media_type,
    };
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
            (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
            (header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=3600")),
        ],
        data,
    ))
}

#[derive(Deserialize)]
struct AttachmentQuery {
    name: String,
}

async fn chat_stop(State(state): State<Shared>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    find_chat(&state, &id)?.stop();
    Ok(Json(json!({ "ok": true })))
}

/// 실행(또는 대화)의 작업 폴더 파일 목록
async fn run_files(State(state): State<Shared>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let run = find_run(&state, &id)?;
    let workspace = run.workspace();
    let listed = {
        let run = run.clone();
        tokio::task::spawn_blocking(move || run.files()).await.map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?
    };
    let files: Vec<Value> = listed
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?
        .into_iter()
        .filter_map(|path| {
            let full = guardrails::resolve_within(&workspace, &path).ok()?;
            let meta = std::fs::symlink_metadata(full).ok()?;
            meta.is_file().then(|| json!({ "path": path, "bytes": meta.len() }))
        })
        .collect();
    Ok(Json(json!({ "workspace": workspace.to_string_lossy(), "files": files })))
}

#[derive(Deserialize)]
struct FileQuery {
    path: String,
}

async fn run_file(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Query(q): Query<FileQuery>,
) -> Result<Json<Value>, ApiError> {
    let run = find_run(&state, &id)?;
    // 보호 경로 규칙 없이 "작업 폴더 밖 금지"만 적용한다. 링크를 거쳐 작업 폴더 밖을 읽지도 않는다.
    let path = guardrails::resolve(&HarnessConfig::default(), &run.workspace(), &q.path)
        .map_err(|v| api_error(StatusCode::BAD_REQUEST, v.detail))?;
    // 화면에 보여 줄 만큼만 읽는다. 큰 파일을 통째로 메모리에 올리지 않는다.
    const LIMIT: u64 = 200_000;
    use std::io::Read as _;
    let file = std::fs::File::open(&path).map_err(|_| api_error(StatusCode::NOT_FOUND, "파일이 없습니다"))?;
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut bytes = Vec::new();
    file.take(LIMIT).read_to_end(&mut bytes).map_err(|_| api_error(StatusCode::NOT_FOUND, "파일을 읽을 수 없습니다"))?;
    let truncated = size > LIMIT;
    let content = String::from_utf8_lossy(&bytes).into_owned();
    Ok(Json(json!({ "path": q.path, "content": content, "truncated": truncated })))
}

/// 실행이 아직 일하는 중인지. 대화는 턴이 진행 중일 때, SOP 는 끝나거나 멈추기 전까지다.
fn run_busy(state: &Shared, run: &Run) -> bool {
    match state.chats.lock().unwrap().get(&run.id) {
        Some(chat) => chat.is_busy(),
        None => run.status() == RunStatus::Running,
    }
}

fn repo_of(run: &Run) -> Result<RepoLink, ApiError> {
    run.repo().cloned().ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "저장소를 연결한 실행이 아닙니다"))
}

/// 저장소를 연결한 실행에서 아직 커밋하지 않은 변경과 diff
async fn run_changes(State(state): State<Shared>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let run = find_run(&state, &id)?;
    let link = repo_of(&run)?;
    let busy = run_busy(&state, &run);
    let workspace = run.workspace();
    let changes = {
        let link = link.clone();
        tokio::task::spawn_blocking(move || link.changes(&workspace))
            .await
            .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?
            .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?
    };
    Ok(Json(json!({ "repo": link, "busy": busy, "changes": changes })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommitRequest {
    message: String,
    /// 사람이 확인한 변경의 식별자(`changes.tree`). 그 뒤에 작업 폴더가 바뀌었으면 커밋하지 않는다.
    tree: String,
    /// 변경에 시크릿으로 보이는 값이 있을 때, 사람이 확인하고 커밋하기로 했는지. 없으면 그런 변경은 커밋하지 않는다.
    #[serde(default)]
    secrets_reviewed: bool,
}

/// 사람이 확인한 변경을 커밋해 원본 저장소의 결과 브랜치에 올린다. 에이전트는 이 경로를 부를 수 없다.
async fn run_commit(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(req): Json<CommitRequest>,
) -> Result<Json<Value>, ApiError> {
    let run = find_run(&state, &id)?;
    let done = commit_reviewed(&state, &run, req.message, req.tree, req.secrets_reviewed, None).await?;
    Ok(Json(json!(done)))
}

/// 사람이 확인한 변경(`tree`)을 커밋하고 `repo.committed` 를 남긴다. 로컬 커밋 화면과 원격 올리기 페이지가 함께 쓴다.
/// 에이전트가 일하는 중이면 409. 확인한 뒤 바뀐 변경과 확인 표시 없는 시크릿 경고는 `RepoLink::commit_as` 가 거절한다.
/// `by` 가 있으면(원격 팀원) 커밋의 작성자를 그 팀원으로 적고 이벤트에 남긴다.
pub(crate) async fn commit_reviewed(
    state: &Shared,
    run: &Run,
    message: String,
    tree: String,
    secrets_reviewed: bool,
    by: Option<(repo::Author, Actor)>,
) -> Result<repo::Committed, ApiError> {
    let link = repo_of(run)?;
    if run_busy(state, run) {
        return Err(api_error(StatusCode::CONFLICT, "에이전트가 아직 작업 중입니다. 끝난 뒤에 커밋하세요"));
    }
    let workspace = run.workspace();
    let message = message.trim().to_string();
    let (author, actor) = by.unzip();
    let recorded = repo::harness_commits(&run.events());
    let done = {
        let message = message.clone();
        tokio::task::spawn_blocking(move || link.commit_as(&workspace, &message, &tree, secrets_reviewed, author.as_ref(), &recorded))
            .await
            .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?
            .map_err(|e| api_error(StatusCode::CONFLICT, format!("{e:#}")))?
    };
    run.emit(EventBody::RepoCommitted {
        branch: done.branch.clone(),
        commit: done.commit.clone(),
        files: done.files,
        message,
        secrets: done.secrets,
        by: actor,
    });
    Ok(done)
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct DeleteRequest {
    /// 저장소를 연결한 실행에 커밋하지 않은 변경이 있어도 지운다. 사람이 확인했을 때만 보낸다.
    #[serde(default)]
    discard_changes: bool,
}

/// 실행의 기록과 작업 폴더를 지운다. 사람이 지난 실행 목록에서 요청했을 때만 부른다.
/// 진행 중인 실행은 지우지 않는다. 저장소를 연결한 실행에 커밋하지 않은 변경이 있으면 `discardChanges` 없이는 지우지 않는다.
/// 작업 폴더는 원본 저장소의 worktree 에서 떼어 내고, 결과 브랜치(`nexus/<실행 id>`)는 남긴다.
/// 미리보기에 쓸 하네스: 실행을 시작할 때 고정한 설정이다. 스냅샷이 없는 실행이면 None.
fn preview_harness(run: &Run) -> Option<HarnessConfig> {
    RunSnapshot::load(run.dir()).ok().map(|s| s.settings.harness)
}

async fn preview_json(state: &Shared, id: &str, config: Option<&HarnessConfig>) -> Value {
    let preview = config.and_then(|c| c.preview.as_ref()).filter(|p| !p.command.trim().is_empty());
    let status = state.previews.lock().await.get(id).map(|p| p.status());
    json!({
        "configured": preview.is_some(),
        "command": preview.map(|p| p.command.clone()),
        "runtime": config.map(|c| c.sandbox.runtime),
        "status": status,
    })
}

/// 미리보기 설정과 서버 상태. 서버 출력의 끝부분도 함께 준다(화면에만 보여 주고 기록에 남기지 않는다).
async fn preview_get(State(state): State<Shared>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let run = find_run(&state, &id)?;
    let config = preview_harness(&run);
    Ok(Json(preview_json(&state, &id, config.as_ref()).await))
}

/// 사람이 누른 "미리보기 시작". 하네스의 `[preview] command` 를 그 실행의 런타임으로 띄운다.
/// 이미 돌고 있으면 그대로 둔다.
async fn preview_start(State(state): State<Shared>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let run = find_run(&state, &id)?;
    let config = preview_harness(&run)
        .ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "실행 설정 스냅샷이 없는 실행은 미리볼 수 없습니다"))?;
    {
        let mut previews = state.previews.lock().await;
        if !previews.get(&id).is_some_and(|p| p.is_running()) {
            let server = PreviewServer::start(&config, &run.workspace()).await.map_err(|e| api_error(StatusCode::BAD_REQUEST, e))?;
            previews.insert(id.clone(), server);
        }
    }
    Ok(Json(preview_json(&state, &id, Some(&config)).await))
}

async fn preview_stop(State(state): State<Shared>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let run = find_run(&state, &id)?;
    let server = state.previews.lock().await.get(&id).cloned();
    if let Some(server) = server {
        server.stop().await;
    }
    let config = preview_harness(&run);
    Ok(Json(preview_json(&state, &id, config.as_ref()).await))
}

async fn run_delete(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(req): Json<DeleteRequest>,
) -> Result<Json<Value>, ApiError> {
    let run = find_run(&state, &id)?;
    if run_busy(&state, &run) {
        return Err(api_error(StatusCode::CONFLICT, "진행 중인 실행은 지울 수 없습니다. 먼저 중단하세요"));
    }
    if history::is_pinned(run.dir()) {
        return Err(api_error(StatusCode::CONFLICT, "고정한 실행은 지울 수 없습니다. 먼저 고정을 푸세요"));
    }
    let branch = run.repo().map(|link| link.branch.clone());
    if let (Some(link), false) = (run.repo().cloned(), req.discard_changes) {
        let workspace = run.workspace();
        // 작업 폴더가 이미 없거나 읽을 수 없으면 잃을 변경도 없다.
        let pending = tokio::task::spawn_blocking(move || link.changes(&workspace).map(|c| c.files.len()).unwrap_or(0))
            .await
            .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        if pending > 0 {
            return Err((
                StatusCode::CONFLICT,
                Json(json!({
                    "error": format!("커밋하지 않은 변경이 {pending}개 있습니다. 지우면 함께 사라집니다"),
                    "uncommitted": pending,
                })),
            ));
        }
    }
    // 지우는 동안 새 지시나 재개가 시작되지 않게 한다. 대화는 "작업 중" 표시를 잡아 새 지시를 막고,
    // SOP 실행은 재개에 쓰는 설정을 먼저 서버의 기억에서 뺀다.
    let chat = state.chats.lock().unwrap().get(&id).cloned();
    let busy = || api_error(StatusCode::CONFLICT, "진행 중인 실행은 지울 수 없습니다. 먼저 중단하세요");
    match &chat {
        Some(session) => {
            if !session.try_begin() {
                return Err(busy());
            }
        }
        None => {
            let resumable = state.sop_runs.lock().unwrap().remove(&id);
            if run.status() == RunStatus::Running {
                // 그 사이에 재개됐다. 지우지 않고 되돌려 놓는다.
                if let Some(ctx) = resumable {
                    state.sop_runs.lock().unwrap().insert(id.clone(), ctx);
                }
                return Err(busy());
            }
        }
    }
    // 미리보기 서버가 작업 폴더의 파일을 잡고 있으면 지울 수 없다. 먼저 끝낸다.
    if let Some(preview) = state.previews.lock().await.remove(&id) {
        preview.stop().await;
    }
    // 작업 폴더를 마운트한 컨테이너가 남아 있으면 폴더를 지우지 못할 수 있다.
    sandbox::release(&run.workspace()).await;
    let removed = {
        let run = run.clone();
        tokio::task::spawn_blocking(move || run.remove()).await.map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?
    };
    if let Err(e) = removed {
        // 지우지 못했으면 대화는 다시 지시를 받을 수 있게 둔다. SOP 실행은 열 때 스냅샷으로 다시 되살린다.
        if let Some(session) = &chat {
            session.cancel_begin();
        }
        return Err(api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")));
    }
    state.chats.lock().unwrap().remove(&id);
    state.runs.lock().unwrap().remove(&id);
    Ok(Json(json!({ "ok": true, "branch": branch })))
}

/// 실행 기록에서 집계한 실패 패턴과 지금까지의 제안
async fn insights_get(State(state): State<Shared>) -> Json<Value> {
    let data = state.cfg.data.clone();
    let stats = tokio::task::spawn_blocking(move || insights::analyze(&data)).await.unwrap_or_default();
    Json(json!({ "stats": stats, "proposals": ProposalStore::new(&state.cfg.data).list() }))
}

#[derive(Deserialize)]
struct BriefDraftRequest {
    engine: String,
    /// 엔진에서 쓸 모델. 없으면 CLI 의 기본 모델.
    #[serde(default)]
    model: Option<String>,
    #[serde(flatten)]
    input: nexus_core::brief::DraftInput,
}

/// 한 줄 요약을 읽고 PRD·스택·아키텍처·코딩 규칙 초안을 엔진에게 받는다. 아무것도 저장하지 않는다.
/// 엔진은 도구 없이 빈 폴더에서 실행되고, 사람이 화면에서 고친 뒤 적용해야 실행에 쓰인다.
async fn brief_draft(State(state): State<Shared>, Json(req): Json<BriefDraftRequest>) -> Result<Json<Value>, ApiError> {
    let root = state.cfg.root.clone();
    let bad = |e: anyhow::Error| api_error(StatusCode::BAD_REQUEST, format!("{e:#}"));
    if req.input.summary.trim().is_empty() {
        return Err(api_error(StatusCode::BAD_REQUEST, "한 줄 요약을 먼저 적으세요"));
    }
    let given = [&req.input.summary, &req.input.prd, &req.input.stack, &req.input.architecture, &req.input.convention];
    too_long(&given.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n"))?;
    let spec = load_engines(&root)
        .map_err(bad)?
        .into_iter()
        .find(|e| e.id == req.engine)
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, format!("엔진 '{}' 을(를) 찾을 수 없습니다", req.engine)))?
        .with_model(req.model.as_deref())
        .map_err(bad)?;
    if !is_available(&spec) {
        return Err(api_error(StatusCode::BAD_REQUEST, format!("'{}' CLI 가 설치돼 있지 않습니다", spec.id)));
    }
    let presets: Vec<nexus_core::brief::PresetChoice> = load_templates(&root)
        .map_err(bad)?
        .into_iter()
        .map(|t| nexus_core::brief::PresetChoice { id: t.id, description: format!("{} — {}", t.name, t.description) })
        .collect();
    let engine_cwd = state.cfg.data.join("engine-cwd");
    std::fs::create_dir_all(&engine_cwd).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let model = CliModel { spec, cwd: engine_cwd };
    let draft = nexus_core::brief::draft(&model, &req.input, &presets)
        .await
        .map_err(|e| api_error(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    Ok(Json(json!(draft)))
}

#[derive(Deserialize)]
struct ProposeRequest {
    engine: String,
}

/// 엔진에게 개선 제안 초안을 받아 "승인 대기"로 저장한다. 프로젝트는 바꾸지 않는다.
async fn insights_propose(State(state): State<Shared>, Json(req): Json<ProposeRequest>) -> Result<Json<Value>, ApiError> {
    let root = state.cfg.root.clone();
    let bad = |e: anyhow::Error| api_error(StatusCode::BAD_REQUEST, format!("{e:#}"));
    let spec = load_engines(&root)
        .map_err(bad)?
        .into_iter()
        .find(|e| e.id == req.engine)
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, format!("엔진 '{}' 을(를) 찾을 수 없습니다", req.engine)))?
        .with_model(None)
        .map_err(bad)?;
    let data = state.cfg.data.clone();
    let stats = tokio::task::spawn_blocking(move || insights::analyze(&data)).await.unwrap_or_default();
    if stats.blocked.is_empty() && stats.hook_failures.is_empty() && stats.circuit_opens == 0 {
        return Err(api_error(StatusCode::BAD_REQUEST, "아직 분석할 실패 기록이 없습니다. 먼저 몇 번 실행해 보세요."));
    }
    let config = HarnessConfig::load(&root).map_err(bad)?;
    let skills: Vec<String> = SkillRegistry::load(&root).map_err(bad)?.meta().into_iter().map(|m| m.name).collect();
    let engine_cwd = state.cfg.data.join("engine-cwd");
    std::fs::create_dir_all(&engine_cwd).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let model = CliModel { spec, cwd: engine_cwd };
    let outcome = insights::draft(&model, &stats, &config, &skills)
        .await
        .map_err(|e| api_error(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    let store = ProposalStore::new(&state.cfg.data);
    for proposal in &outcome.proposals {
        store.save(proposal).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    }
    Ok(Json(json!({ "created": outcome.proposals.len(), "dropped": outcome.dropped, "proposals": store.list() })))
}

#[derive(Deserialize)]
struct ResolveRequest {
    approve: bool,
}

/// 사람의 승인·반려를 반영한다. 승인일 때만 스킬 파일이나 harness.toml 이 바뀐다.
async fn insights_resolve(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(req): Json<ResolveRequest>,
) -> Result<Json<Value>, ApiError> {
    let data = state.cfg.data.clone();
    let root = state.cfg.root.clone();
    let (proposal, proposals) = tokio::task::spawn_blocking(move || {
        let store = ProposalStore::new(&data);
        let proposal = insights::resolve(&store, &id, req.approve, &root)?;
        Ok::<_, anyhow::Error>((proposal, store.list()))
    })
    .await
    .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?
    .map_err(|e| api_error(StatusCode::CONFLICT, format!("{e:#}")))?;
    Ok(Json(json!({ "proposal": proposal, "proposals": proposals })))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct SandboxRequest {
    /// 확인할 하네스 설정(TOML). 없으면 프로젝트의 harness.toml.
    harness_toml: Option<String>,
}

fn sandbox_config(state: &Shared, req: &SandboxRequest) -> Result<HarnessConfig, ApiError> {
    let bad = |e: anyhow::Error| api_error(StatusCode::BAD_REQUEST, format!("{e:#}"));
    match req.harness_toml.as_deref().filter(|t| !t.trim().is_empty()) {
        Some(text) => HarnessConfig::parse(text).map_err(bad),
        None => HarnessConfig::load(&state.cfg.root).map_err(bad),
    }
}

/// 샌드박스를 지금 쓸 수 있는지 알려 준다. 이미지가 `templates/images` 의 정의로 만드는 것이면
/// 그 정의(`definition`), 만든 이미지가 지금 정의와 다른지(`outdated`), 진행 중인 빌드(`build`)도 함께 알려 준다.
async fn sandbox_status(State(state): State<Shared>, Json(req): Json<SandboxRequest>) -> Result<Json<Value>, ApiError> {
    let config = sandbox_config(&state, &req)?;
    sandbox_report(&state, &config).await
}

async fn sandbox_report(state: &Shared, config: &HarnessConfig) -> Result<Json<Value>, ApiError> {
    let mut value = json!(sandbox::status(config).await);
    if config.sandbox.runtime != nexus_core::config::Runtime::Docker {
        return Ok(Json(value));
    }
    let defs = images::load_definitions(&state.cfg.root).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    let Some(def) = images::find_for(&defs, &config.sandbox.image) else { return Ok(Json(value)) };
    let ready = value["ready"].as_bool().unwrap_or(false);
    let outdated = ready && images::built_hash(&def.tag).await.is_some_and(|built| built != def.hash);
    let build = state.builds.lock().unwrap().get(&def.id).cloned();
    value["definition"] = json!({ "id": def.id, "name": def.name, "description": def.description });
    value["outdated"] = json!(outdated);
    value["build"] = json!(build);
    Ok(Json(value))
}

/// 하네스의 이미지를 `templates/images` 의 정의로 만든다. 사람이 Studio 에서 눌렀을 때만 부른다.
/// 몇 분 걸리므로 바로 돌아오고, 진행은 상태 확인(`/api/sandbox/status`)의 `build` 로 알려 준다.
async fn sandbox_build(State(state): State<Shared>, Json(req): Json<SandboxRequest>) -> Result<Json<Value>, ApiError> {
    let config = sandbox_config(&state, &req)?;
    let defs = images::load_definitions(&state.cfg.root).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    let def = images::find_for(&defs, &config.sandbox.image).cloned().ok_or_else(|| {
        api_error(
            StatusCode::BAD_REQUEST,
            format!("이미지 '{}' 의 정의가 templates/images 에 없습니다. 공개 이미지라면 받기를 쓰세요", config.sandbox.image),
        )
    })?;
    {
        let mut builds = state.builds.lock().unwrap();
        if builds.get(&def.id).is_some_and(|b| b.state == "running") {
            return Err(api_error(StatusCode::CONFLICT, "이 이미지를 이미 만들고 있습니다"));
        }
        builds.insert(def.id.clone(), ImageBuild { state: "running", log: Default::default(), error: None });
    }
    let (task_state, root) = (state.clone(), state.cfg.root.clone());
    tokio::spawn(async move {
        let id = def.id.clone();
        let log_state = task_state.clone();
        let result = images::build(&root, &def, |line| {
            if let Some(build) = log_state.builds.lock().unwrap().get_mut(&id) {
                build.log.push_back(line);
                while build.log.len() > BUILD_LOG_LINES {
                    build.log.pop_front();
                }
            }
        })
        .await;
        if let Some(build) = task_state.builds.lock().unwrap().get_mut(&id) {
            match result {
                // 앞선 이미지로 띄워 둔 컨테이너는 아래에서 정리한다.
                Ok(()) => build.state = "done",
                Err(e) => {
                    build.state = "failed";
                    build.error = Some(format!("{e:#}"));
                }
            }
        }
        sandbox::release_all().await;
    });
    sandbox_report(&state, &config).await
}

/// 샌드박스 이미지를 받은 뒤 상태를 다시 알려 준다.
async fn sandbox_pull(State(state): State<Shared>, Json(req): Json<SandboxRequest>) -> Result<Json<Value>, ApiError> {
    let config = sandbox_config(&state, &req)?;
    sandbox::pull_image(&config).await.map_err(|e| api_error(StatusCode::BAD_GATEWAY, e))?;
    sandbox_report(&state, &config).await
}

pub fn router(cfg: AppConfig) -> Router {
    build(cfg, None).0
}

/// 로컬 라우터와, 서버를 품은 프로그램이 쓰는 손잡이를 만든다. 원격 창구는 열지 않는다(데스크톱 앱).
pub fn build(cfg: AppConfig, notifier: Option<Notifier>) -> (Router, Control) {
    let state = new_state(cfg, notifier, None, None);
    (local_router(state.clone()), Control(state))
}

/// 웹 서버 실행 파일이 쓰는 라우터 묶음
pub struct Built {
    /// 127.0.0.1 의 Studio 와 로컬 API(`guard_local`). `build` 가 돌려주는 것과 같다.
    pub local: Router,
    /// 원격 창구가 열렸으면 공개 라우터와 그 주소(`remote.toml` 의 bind, port)
    pub public: Option<(Router, std::net::SocketAddr)>,
    pub control: Control,
    /// `remote.toml` 이 켜져 있지만 열 수 없었던 이유. 이때도 로컬 서버는 뜬다.
    pub remote_error: Option<String>,
}

/// 로컬 라우터와, `remote.toml` 이 켜져 있으면 공개 라우터까지 만든다. 원격 설정이 틀려도 실패하지 않고
/// 그 이유를 `remote_error` 에 담는다.
pub fn build_all(cfg: AppConfig, notifier: Option<Notifier>) -> anyhow::Result<Built> {
    let (remote, remote_error) = match remote::open(&cfg) {
        Ok(remote) => (remote, None),
        Err(e) => (None, Some(format!("{e:#}"))),
    };
    let state = new_state(cfg, notifier, remote, remote_error.clone());
    let public = state.remote.as_ref().map(|r| (remote::router(state.clone()), r.addr));
    Ok(Built { local: local_router(state.clone()), public, control: Control(state), remote_error })
}

fn new_state(cfg: AppConfig, notifier: Option<Notifier>, remote: Option<remote::Remote>, remote_error: Option<String>) -> Shared {
    Arc::new(AppState {
        notifier,
        cfg, runs: Mutex::new(HashMap::new()), chats: Mutex::new(HashMap::new()), sop_runs: Mutex::new(HashMap::new()), builds: Mutex::new(HashMap::new()),
        previews: tokio::sync::Mutex::new(HashMap::new()),
        remote,
        remote_error,
        closing: tokio::sync::watch::channel(false).0,
    })
}

fn local_router(state: Shared) -> Router {
    let studio = state.cfg.studio.clone();
    Router::new()
        .route("/api/bootstrap", get(bootstrap))
        .route("/api/brief/draft", post(brief_draft))
        .route("/api/harness/detect", post(harness_detect))
        .route("/api/repo/inspect", post(repo_inspect))
        .route("/api/folders", post(list_folders))
        .route("/api/reference/check", post(reference_check))
        .route("/api/harness/generate", post(harness_generate))
        .route("/api/harness/save", post(harness_save))
        .route("/api/runs", post(start_run).layer(DefaultBodyLimit::max(MESSAGE_BODY_LIMIT)).get(list_runs))
        .route("/api/runs/uncommitted", get(work::runs_uncommitted))
        .route("/api/runs/{id}/restore", post(work::run_restore))
        .route("/api/runs/{id}/chat", post(work::run_continue))
        .route("/api/runs/{id}/review", get(work::run_review))
        .route("/api/runs/{id}/archive", get(work::run_archive))
        .route("/api/runs/{id}/export", post(work::run_export))
        .route("/api/runs/{id}/open", post(work::run_open))
        .route("/api/runs/{id}/pin", post(work::run_pin))
        .route("/api/runs/{id}/events", get(run_events))
        .route("/api/runs/{id}/config", get(run_config))
        .route("/api/runs/{id}/approval", post(approve))
        .route("/api/runs/{id}/stop", post(stop_run))
        .route("/api/runs/{id}/resume", post(resume_run))
        .route("/api/runs/{id}/files", get(run_files))
        .route("/api/runs/{id}/file", get(run_file))
        .route("/api/runs/{id}/attachment", get(run_attachment))
        .route("/api/runs/{id}/changes", get(run_changes))
        .route("/api/runs/{id}/commit", post(run_commit))
        .route("/api/runs/{id}/delete", post(run_delete))
        .route("/api/memory", get(tools::memory_list))
        .route("/api/memory/{id}/delete", post(tools::memory_delete))
        .route("/api/memory/{id}/move", post(tools::memory_move))
        .route("/api/brief/number", post(tools::brief_number))
        .route("/api/brief/load", post(tools::brief_load))
        .route("/api/brief/save", post(tools::brief_save))
        .route("/api/engines/{id}/check", post(tools::engine_check))
        .route("/api/engines/{id}/models", post(tools::model_add))
        .route("/api/engines/{id}/models/delete", post(tools::model_remove))
        .route("/api/stats", get(tools::stats_get))
        .route("/api/runs/{id}/preview", get(preview_get))
        .route("/api/runs/{id}/preview/start", post(preview_start))
        .route("/api/runs/{id}/preview/stop", post(preview_stop))
        .route("/api/insights", get(insights_get))
        .route("/api/insights/propose", post(insights_propose))
        .route("/api/insights/proposals/{id}", post(insights_resolve))
        .route("/api/sandbox/status", post(sandbox_status))
        .route("/api/sandbox/pull", post(sandbox_pull))
        .route("/api/sandbox/build", post(sandbox_build))
        .route("/api/chat", post(start_chat))
        .route("/api/chat/{id}/messages", post(chat_message).layer(DefaultBodyLimit::max(MESSAGE_BODY_LIMIT)))
        .route("/api/chat/{id}/stop", post(chat_stop))
        // 원격 접속 관리. 로컬 라우터에만 있다(공개 라우터에는 올리지 않는다).
        .route("/api/remote", get(remote_admin::overview))
        .route("/api/remote/accounts", post(remote_admin::add_account))
        .route("/api/remote/accounts/{id}/password", post(remote_admin::reset_password))
        .route("/api/remote/accounts/{id}/totp", post(remote_admin::reset_totp))
        .route("/api/remote/accounts/{id}/disabled", post(remote_admin::set_disabled))
        .route("/api/remote/accounts/{id}/role", post(remote_admin::set_role))
        .route("/api/remote/grants/{id}/revoke", post(remote_admin::revoke_grant))
        .with_state(state)
        // Studio 의 정적 파일. 페이지(HTML)에는 실행할 수 있는 스크립트를 묶는 정책을 붙인다(`csp::add_policy`).
        .fallback_service(
            Router::new()
                .fallback_service(ServeDir::new(&studio).fallback(ServeFile::new(studio.join("index.html"))))
                .layer(axum::middleware::map_response(csp::add_policy)),
        )
        // 다른 사이트 주소로 부른 요청과 다른 웹사이트가 보낸 요청은 어떤 경로든 받지 않는다.
        .layer(axum::middleware::from_fn(guard_local))
        // 다른 웹사이트가 이 로컬 API 를 부르지 못하게, 개발용 Studio(next dev) 출처만 허용한다.
        .layer({
            let cors = CorsLayer::new()
                .allow_methods([Method::GET, Method::POST])
                .allow_headers([header::CONTENT_TYPE, header::HeaderName::from_static("last-event-id")]);
            if allow_dev_origins() {
                cors.allow_origin([
                    HeaderValue::from_static("http://localhost:3000"),
                    HeaderValue::from_static("http://127.0.0.1:3000"),
                ])
            } else {
                cors
            }
        })
}

pub async fn run(listener: tokio::net::TcpListener, router: Router) -> anyhow::Result<()> {
    axum::serve(listener, router).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_run_whose_snapshot_cannot_be_saved_is_refused() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let sop = load_sops(&root).unwrap().into_iter().find(|s| !s.interactive).unwrap();
        let data = std::env::temp_dir().join(format!("nexus-snapshot-fail-{}", std::process::id()));
        let run = Run::new(&sop.id, &data).unwrap();
        // 남길 곳이 없다.
        std::fs::remove_dir_all(run.dir()).unwrap();
        let settings = || RunSettings {
            kind: RunKind::Sop,
            engine: None,
            model: None,
            harness_name: "project".into(),
            harness: HarnessConfig::default(),
            sop: sop.clone(),
            goal: Some("목표".into()),
            brief: None,
            skills: None,
        };
        assert!(save_snapshot(&run, settings(), None).is_ok(), "로컬 실행은 그대로 시작한다");
        let actor = Actor { account_id: "kim".into(), name: "김".into() };
        let (status, _) = save_snapshot(&run, settings(), Some(actor)).unwrap_err();
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        let _ = std::fs::remove_dir_all(&data);
    }
}
