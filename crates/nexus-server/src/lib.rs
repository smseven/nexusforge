//! NexusForge API 서버. Studio 정적 파일과 실행 API(SSE 포함)를 한 포트에서 제공한다.
//! 웹 서버 바이너리와 데스크톱 앱이 같은 `serve` 를 쓴다.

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
use nexus_core::insights::{self, ProposalStore};
use nexus_core::memory::MemoryStore;
use nexus_core::model::{EventBody, RunStatus};
use nexus_core::repo::{self, RepoLink};
use nexus_core::provider::{AgentProvider, LlmProvider, SimulatedProvider};
use nexus_core::reference;
use nexus_core::sandbox;
use nexus_core::skills::SkillRegistry;
use nexus_core::sop::load_sops;
use nexus_core::templates::load_templates;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_stream::wrappers::BroadcastStream;
use axum::http::{header, HeaderValue, Method};
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};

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
}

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
            })
        })
        .collect();
    Ok(Json(json!({
        "engines": engines,
        "version": env!("CARGO_PKG_VERSION"),
        "provider": "simulated",
        "sops": sops,
        "skills": skills.meta(),
        "harness": harness,
        "harnessPresets": templates,
        "briefTemplates": briefs,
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
    repo_path: Option<&str>,
    config: &mut HarnessConfig,
) -> Result<Arc<Run>, ApiError> {
    let Some(path) = repo_path.map(str::trim).filter(|p| !p.is_empty()) else {
        return Run::new(sop_id, &state.cfg.data).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e));
    };
    repo::harden(config);
    let (sop_id, data, source) = (sop_id.to_string(), state.cfg.data.clone(), PathBuf::from(path));
    tokio::task::spawn_blocking(move || Run::with_repo(&sop_id, &data, &source))
        .await
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, format!("{e:#}")))
}

async fn start_run(State(state): State<Shared>, Json(req): Json<StartRun>) -> Result<Json<Value>, ApiError> {
    let root = state.cfg.root.clone();
    let bad = |e: anyhow::Error| api_error(StatusCode::BAD_REQUEST, format!("{e:#}"));
    let sop = load_sops(&root)
        .map_err(bad)?
        .into_iter()
        .find(|s| s.id == req.sop_id)
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, format!("SOP '{}' 을(를) 찾을 수 없습니다", req.sop_id)))?;
    if sop.interactive {
        return Err(api_error(StatusCode::BAD_REQUEST, "대화형 SOP 는 대화창에서 시작하세요"));
    }
    let goal = req.goal.trim().to_string();
    if goal.is_empty() {
        return Err(api_error(StatusCode::BAD_REQUEST, "목표를 입력하세요"));
    }
    too_long(&goal)?;
    let (harness_name, mut config) = match req.harness_toml.as_deref().filter(|t| !t.trim().is_empty()) {
        Some(text) => ("generated".to_string(), HarnessConfig::parse(text).map_err(bad)?),
        None => ("project".to_string(), HarnessConfig::load(&root).map_err(bad)?),
    };
    // 엔진이 받는 자료 종류. 시뮬레이션이면 None 이고 참조 문서를 연결하지 않는다.
    let (provider, media_kinds): (Arc<dyn AgentProvider>, Option<Vec<Kind>>) = if let Some(id) = req.engine.as_deref() {
        let spec = load_engines(&root).map_err(bad)?.into_iter().find(|e| e.id == id)
            .ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "등록되지 않은 AI 엔진입니다"))?
            .with_model(req.model.as_deref())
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
    let reference = match &media_kinds {
        Some(kinds) => inspect_reference(req.reference_path.as_deref(), &config, kinds).await?,
        None => None,
    };
    let run = create_run(&state, &sop.id, req.repo_path.as_deref(), &mut config).await?;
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
    state.runs.lock().unwrap().insert(run.id.clone(), run.clone());
    state.sop_runs.lock().unwrap().insert(run.id.clone(), SopRun { engine: engine.clone(), sop: sop.clone(), goal: goal.clone() });
    let id = run.id.clone();
    let repo = run.repo().cloned();
    tokio::spawn(async move { engine.execute(run, sop, goal).await });
    Ok(Json(json!({ "runId": id, "repo": repo })))
}

fn find_sop_run(state: &Shared, id: &str) -> Result<(Arc<Run>, SopRun), ApiError> {
    let run = find_run(state, id)?;
    let ctx = state.sop_runs.lock().unwrap().get(id).cloned()
        .ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "이 실행은 이어서 실행할 수 없습니다. 지난 기록으로 다시 연 실행이거나 SOP 실행이 아닙니다"))?;
    Ok((run, ctx))
}

/// 지난 실행 목록(최근 것부터). `live` 는 이 서버가 아직 기억하고 있어 이어서 쓸 수 있는 실행이다:
/// 대화는 계속 지시할 수 있고, SOP 실행은 중단·재개할 수 있다. 그 밖의 실행은 읽기 전용으로 열린다.
async fn list_runs(State(state): State<Shared>) -> Result<Json<Value>, ApiError> {
    let data = state.cfg.data.clone();
    let runs = tokio::task::spawn_blocking(move || history::list(&data, 100))
        .await
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let chats = state.chats.lock().unwrap();
    let sops = state.sop_runs.lock().unwrap();
    let runs: Vec<Value> = runs
        .into_iter()
        .map(|run| {
            let live = chats.contains_key(&run.id) || sops.contains_key(&run.id);
            let mut value = json!(run);
            value["live"] = json!(live);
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
    let (run, ctx) = find_sop_run(&state, &id)?;
    let from = run.prepare_resume(&ctx.sop).map_err(|e| api_error(StatusCode::CONFLICT, e))?;
    tokio::spawn(async move { ctx.engine.resume(run, ctx.sop, ctx.goal, from).await });
    Ok(Json(json!({ "ok": true })))
}

/// 이 서버가 기억하는 실행을 찾고, 없으면 디스크에 남은 지난 실행을 읽기 전용으로 다시 연다.
fn find_run(state: &Shared, id: &str) -> Result<Arc<Run>, ApiError> {
    let mut runs = state.runs.lock().unwrap();
    if let Some(run) = runs.get(id) {
        return Ok(run.clone());
    }
    let run = Run::open(&state.cfg.data, id).map_err(|e| api_error(StatusCode::NOT_FOUND, format!("{e:#}")))?;
    runs.insert(id.to_string(), run.clone());
    Ok(run)
}

async fn run_events(
    State(state): State<Shared>,
    Path(id): Path<String>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let run = find_run(&state, &id)?;
    let (past, rx) = run.subscribe();
    let last = past.last().map(|e| e.seq).unwrap_or(0);
    let live = BroadcastStream::new(rx).filter_map(move |r| async move { r.ok().filter(|e| e.seq > last) });
    let stream = stream::iter(past)
        .chain(live)
        .map(|e| Ok(Event::default().data(serde_json::to_string(&e).unwrap_or_default())));
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Approval {
    step_id: String,
    approved: bool,
}

async fn approve(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(req): Json<Approval>,
) -> Result<Json<Value>, ApiError> {
    let run = find_run(&state, &id)?;
    if run.resolve_approval(&req.step_id, req.approved) {
        Ok(Json(json!({ "ok": true })))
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
        .find(|e| e.id == req.engine)
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, format!("엔진 '{}' 을(를) 찾을 수 없습니다", req.engine)))?
        .with_model(req.model.as_deref())
        .map_err(bad)?;
    if !is_available(&spec) {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            format!("'{}' CLI 가 설치돼 있지 않습니다. {}", spec.id, spec.login_hint.clone().unwrap_or_default()),
        ));
    }
    let (harness_name, mut config) = match req.harness_toml.as_deref().filter(|t| !t.trim().is_empty()) {
        Some(text) => ("generated", HarnessConfig::parse(text).map_err(bad)?),
        None => ("project", HarnessConfig::load(&root).map_err(bad)?),
    };
    // 엔진 CLI 는 작업 폴더가 아닌 빈 폴더에서 실행해, 엔진이 작업 폴더를 직접 건드릴 여지를 없앤다.
    let engine_cwd = state.cfg.data.join("engine-cwd");
    std::fs::create_dir_all(&engine_cwd).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let engine_name = spec.name.clone();
    let model = Arc::new(CliModel { spec, cwd: engine_cwd });
    let skills = SkillRegistry::load(&root).map_err(bad)?;
    let brief = req.brief.as_deref().unwrap_or_default();
    too_long(brief)?;
    let reference = inspect_reference(req.reference_path.as_deref(), &config, &model.media_kinds()).await?;
    let run = create_run(&state, &sop.id, req.repo_path.as_deref(), &mut config).await?;
    if let Some((folder, prepared)) = &reference {
        run.attach_reference(folder, &prepared.summary());
    }
    let session = ChatSession::with_run(run, &sop, model, config, skills, &state.cfg.data).map_err(bad)?;
    session.set_brief(brief);
    let id = session.run.id.clone();
    state.runs.lock().unwrap().insert(id.clone(), session.run.clone());
    state.chats.lock().unwrap().insert(id.clone(), session.clone());
    Ok(Json(json!({
        "sessionId": id,
        "engine": engine_name,
        "harness": harness_name,
        "workspace": session.run.workspace().to_string_lossy(),
        "repo": session.run.repo(),
    })))
}

fn find_chat(state: &Shared, id: &str) -> Result<Arc<ChatSession>, ApiError> {
    state
        .chats
        .lock()
        .unwrap()
        .get(id)
        .cloned()
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "대화를 찾을 수 없습니다"))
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
    let session = find_chat(&state, &id)?;
    let text = req.text.trim().to_string();
    if text.is_empty() && req.attachments.is_empty() {
        return Err(api_error(StatusCode::BAD_REQUEST, "메시지를 입력하세요"));
    }
    if req.attachments.len() > attachments::PER_MESSAGE {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            format!("자료는 한 번에 {}개까지 넘길 수 있습니다", attachments::PER_MESSAGE),
        ));
    }
    // 턴을 시작하기 전에 모든 자료를 확인한다: 형식, 크기, 이미지·PDF 는 이 대화의 엔진이 받는지.
    let bad = |e: anyhow::Error| api_error(StatusCode::BAD_REQUEST, format!("{e:#}"));
    let kinds = session.media_kinds();
    let mut uploads: Vec<(String, Vec<u8>)> = Vec::new();
    for upload in req.attachments {
        let data = attachments::decode(&upload.data).map_err(bad)?;
        attachments::check(&upload.name, &data, &kinds).map_err(bad)?;
        uploads.push((upload.name, data));
    }
    if !session.try_begin() {
        return Err(api_error(StatusCode::CONFLICT, "에이전트가 아직 작업 중입니다"));
    }
    let store = session.attachment_store();
    let mut saved = Vec::new();
    for (name, data) in &uploads {
        match store.save(name, data) {
            Ok(attachment) => saved.push(attachment),
            Err(e) => {
                session.cancel_begin();
                return Err(api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")));
            }
        }
    }
    tokio::spawn(session.run_turn_with(text, saved));
    Ok(Json(json!({ "ok": true })))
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
        .map(|path| {
            let bytes = std::fs::metadata(workspace.join(&path)).map(|m| m.len()).unwrap_or(0);
            json!({ "path": path, "bytes": bytes })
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
    // 보호 경로 규칙 없이 "작업 폴더 밖 금지"만 적용한다.
    if let Some(v) = guardrails::check_path(&HarnessConfig::default(), &q.path) {
        return Err(api_error(StatusCode::BAD_REQUEST, v.detail));
    }
    let bytes = std::fs::read(run.workspace().join(&q.path)).map_err(|_| api_error(StatusCode::NOT_FOUND, "파일이 없습니다"))?;
    const LIMIT: usize = 200_000;
    let truncated = bytes.len() > LIMIT;
    let content = String::from_utf8_lossy(&bytes[..bytes.len().min(LIMIT)]).into_owned();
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
struct CommitRequest {
    message: String,
    /// 사람이 확인한 변경의 식별자(`changes.tree`). 그 뒤에 작업 폴더가 바뀌었으면 커밋하지 않는다.
    tree: String,
}

/// 사람이 확인한 변경을 커밋해 원본 저장소의 결과 브랜치에 올린다. 에이전트는 이 경로를 부를 수 없다.
async fn run_commit(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(req): Json<CommitRequest>,
) -> Result<Json<Value>, ApiError> {
    let run = find_run(&state, &id)?;
    let link = repo_of(&run)?;
    if run_busy(&state, &run) {
        return Err(api_error(StatusCode::CONFLICT, "에이전트가 아직 작업 중입니다. 끝난 뒤에 커밋하세요"));
    }
    let workspace = run.workspace();
    let message = req.message.trim().to_string();
    let done = {
        let message = message.clone();
        tokio::task::spawn_blocking(move || link.commit(&workspace, &message, &req.tree))
            .await
            .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?
            .map_err(|e| api_error(StatusCode::CONFLICT, format!("{e:#}")))?
    };
    run.emit(EventBody::RepoCommitted {
        branch: done.branch.clone(),
        commit: done.commit.clone(),
        files: done.files,
        message,
    });
    Ok(Json(json!(done)))
}

/// 장기 메모리 목록
async fn memory_list(State(state): State<Shared>) -> Json<Value> {
    Json(json!({ "entries": MemoryStore::new(&state.cfg.data).list() }))
}

async fn memory_delete(State(state): State<Shared>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let removed = MemoryStore::new(&state.cfg.data)
        .remove(&id)
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if removed {
        Ok(Json(json!({ "ok": true })))
    } else {
        Err(api_error(StatusCode::NOT_FOUND, "메모를 찾을 수 없습니다"))
    }
}

/// 실행 기록에서 집계한 실패 패턴과 지금까지의 제안
async fn insights_get(State(state): State<Shared>) -> Json<Value> {
    let data = state.cfg.data.clone();
    let stats = tokio::task::spawn_blocking(move || insights::analyze(&data)).await.unwrap_or_default();
    Json(json!({ "stats": stats, "proposals": ProposalStore::new(&state.cfg.data).list() }))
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
    let store = ProposalStore::new(&state.cfg.data);
    let proposal = insights::resolve(&store, &id, req.approve, &state.cfg.root)
        .map_err(|e| api_error(StatusCode::CONFLICT, format!("{e:#}")))?;
    Ok(Json(json!({ "proposal": proposal, "proposals": store.list() })))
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

/// 샌드박스를 지금 쓸 수 있는지 알려 준다.
async fn sandbox_status(State(state): State<Shared>, Json(req): Json<SandboxRequest>) -> Result<Json<Value>, ApiError> {
    let config = sandbox_config(&state, &req)?;
    Ok(Json(json!(sandbox::status(&config).await)))
}

/// 샌드박스 이미지를 받은 뒤 상태를 다시 알려 준다.
async fn sandbox_pull(State(state): State<Shared>, Json(req): Json<SandboxRequest>) -> Result<Json<Value>, ApiError> {
    let config = sandbox_config(&state, &req)?;
    sandbox::pull_image(&config).await.map_err(|e| api_error(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!(sandbox::status(&config).await)))
}

pub fn router(cfg: AppConfig) -> Router {
    let studio = cfg.studio.clone();
    let state: Shared = Arc::new(AppState { cfg, runs: Mutex::new(HashMap::new()), chats: Mutex::new(HashMap::new()), sop_runs: Mutex::new(HashMap::new()) });
    Router::new()
        .route("/api/bootstrap", get(bootstrap))
        .route("/api/harness/detect", post(harness_detect))
        .route("/api/repo/inspect", post(repo_inspect))
        .route("/api/folders", post(list_folders))
        .route("/api/reference/check", post(reference_check))
        .route("/api/harness/generate", post(harness_generate))
        .route("/api/harness/save", post(harness_save))
        .route("/api/runs", post(start_run).get(list_runs))
        .route("/api/runs/{id}/events", get(run_events))
        .route("/api/runs/{id}/approval", post(approve))
        .route("/api/runs/{id}/stop", post(stop_run))
        .route("/api/runs/{id}/resume", post(resume_run))
        .route("/api/runs/{id}/files", get(run_files))
        .route("/api/runs/{id}/file", get(run_file))
        .route("/api/runs/{id}/attachment", get(run_attachment))
        .route("/api/runs/{id}/changes", get(run_changes))
        .route("/api/runs/{id}/commit", post(run_commit))
        .route("/api/memory", get(memory_list))
        .route("/api/memory/{id}/delete", post(memory_delete))
        .route("/api/insights", get(insights_get))
        .route("/api/insights/propose", post(insights_propose))
        .route("/api/insights/proposals/{id}", post(insights_resolve))
        .route("/api/sandbox/status", post(sandbox_status))
        .route("/api/sandbox/pull", post(sandbox_pull))
        .route("/api/chat", post(start_chat))
        .route("/api/chat/{id}/messages", post(chat_message).layer(DefaultBodyLimit::max(MESSAGE_BODY_LIMIT)))
        .route("/api/chat/{id}/stop", post(chat_stop))
        .with_state(state)
        .fallback_service(ServeDir::new(&studio).fallback(ServeFile::new(studio.join("index.html"))))
        // 다른 웹사이트가 이 로컬 API 를 부르지 못하게, 개발용 Studio(next dev) 출처만 허용한다.
        .layer(
            CorsLayer::new()
                .allow_origin([
                    HeaderValue::from_static("http://localhost:3000"),
                    HeaderValue::from_static("http://127.0.0.1:3000"),
                ])
                .allow_methods([Method::GET, Method::POST])
                .allow_headers([header::CONTENT_TYPE]),
        )
}

pub async fn serve(listener: tokio::net::TcpListener, cfg: AppConfig) -> anyhow::Result<()> {
    axum::serve(listener, router(cfg)).await?;
    Ok(())
}
