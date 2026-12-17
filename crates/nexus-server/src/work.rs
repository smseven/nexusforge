//! 실행의 결과를 다루는 API: 체크포인트 되돌리기, 완료한 SOP 를 대화로 이어 가기, 승인 검토 자료, 내보내기, 고정.
//! 모두 사람이 Studio 에서 눌렀을 때만 부른다. 에이전트는 이 경로를 부를 수 없다.

use std::path::PathBuf;

use axum::extract::{Path, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use nexus_core::attachments::{self, Attachment, Kind, Store};
use nexus_core::engine::Run;
use nexus_core::export::{self, Opener};
use nexus_core::history;
use nexus_core::model::{EventBody, RunStatus};
use nexus_core::review;
use nexus_core::snapshot::{RunKind, RunSettings, RunSnapshot};
use nexus_core::sop::load_sops;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{api_error, cli_model, ensure_live, find_run, find_sop_run, run_busy, ApiError, Shared, Upload};

/// 화면이 올린 자료를 읽고 받을 수 있는지 모두 확인한다. 하나라도 받을 수 없으면 아무것도 보관하지 않는다.
pub(super) fn decode_uploads(uploads: Vec<Upload>, kinds: &[Kind]) -> Result<Vec<(String, Vec<u8>)>, ApiError> {
    if uploads.len() > attachments::PER_MESSAGE {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            format!("자료는 한 번에 {}개까지 넘길 수 있습니다", attachments::PER_MESSAGE),
        ));
    }
    let bad = |e: anyhow::Error| api_error(StatusCode::BAD_REQUEST, format!("{e:#}"));
    let mut decoded = Vec::new();
    for upload in uploads {
        let data = attachments::decode(&upload.data).map_err(bad)?;
        attachments::check(&upload.name, &data, kinds).map_err(bad)?;
        decoded.push((upload.name, data));
    }
    Ok(decoded)
}

pub(super) fn save_uploads(store: &Store, uploads: &[(String, Vec<u8>)]) -> anyhow::Result<Vec<Attachment>> {
    uploads.iter().map(|(name, data)| store.save(name, data)).collect()
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> Result<anyhow::Result<T>, ApiError> {
    tokio::task::spawn_blocking(work).await.map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))
}

const STILL_WORKING: &str = "에이전트가 아직 작업 중입니다. 끝나거나 멈춘 뒤에 하세요";

#[derive(Deserialize)]
pub(super) struct RestoreRequest {
    /// 되돌릴 체크포인트(`checkpoint.saved`)의 이벤트 번호
    seq: u64,
}

/// 작업 폴더를 체크포인트의 상태로 되돌린다. 되돌리기 직전의 상태도 체크포인트로 남긴다.
/// 진행 중인 실행에는 할 수 없다. SOP 실행은 멈춤이 되고, 재개하면 그 단계 다음부터 다시 한다.
pub(super) async fn run_restore(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(req): Json<RestoreRequest>,
) -> Result<Json<Value>, ApiError> {
    let run = find_run(&state, &id)?;
    let busy = || api_error(StatusCode::CONFLICT, STILL_WORKING);
    let chat = state.chats.lock().unwrap().get(&id).cloned();
    // 되돌리는 동안 새 지시, 재개, 삭제가 끼어들지 않게 잡아 둔다.
    let before = match &chat {
        Some(session) if !session.try_begin() => return Err(busy()),
        Some(_) => None,
        None => Some(run.reserve().ok_or_else(busy)?),
    };
    let result = {
        let run = run.clone();
        blocking(move || run.restore_checkpoint(req.seq)).await
    };
    if let Some(session) = &chat {
        if matches!(result, Ok(Ok(()))) {
            let step = run.events().iter().rev().find_map(|e| match &e.body {
                EventBody::CheckpointRestored { step_id, .. } => Some(step_id.clone()),
                _ => None,
            });
            session.note_restored(&step.unwrap_or_default());
        }
        session.cancel_begin();
    } else if let (Some(status), false) = (before, matches!(result, Ok(Ok(())))) {
        run.release(status);
    }
    result?.map_err(|e| api_error(StatusCode::CONFLICT, format!("{e:#}")))?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub(super) struct ContinueRequest {
    engine: String,
    #[serde(default)]
    model: Option<String>,
}

/// 완료한 SOP 실행을 같은 작업 폴더(저장소 연결과 결과 브랜치 포함)에서 대화형 개발로 바꾼다.
/// 하네스는 SOP 실행에 쓰던 것을 그대로 쓰고, SOP 의 목표가 대화의 프로젝트 브리프가 된다. 되돌릴 수 없다.
pub(super) async fn run_continue(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(req): Json<ContinueRequest>,
) -> Result<Json<Value>, ApiError> {
    let bad = |e: anyhow::Error| api_error(StatusCode::BAD_REQUEST, format!("{e:#}"));
    let (run, _) = find_sop_run(&state, &id)?;
    let model = req.model.as_deref().map(str::trim).filter(|m| !m.is_empty()).map(String::from);
    // 엔진과 모델을 먼저 확인한다. 쓸 수 없는 엔진으로 바꾸면 대화도 SOP 도 아닌 실행이 남는다.
    cli_model(&state, &req.engine, model.as_deref()).map_err(bad)?;
    let chat_sop = load_sops(&state.cfg.root)
        .map_err(bad)?
        .into_iter()
        .find(|s| s.interactive)
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "대화형 SOP(interactive: true)가 없습니다"))?;
    if run.status() != RunStatus::Completed {
        return Err(api_error(StatusCode::CONFLICT, "완료한 SOP 실행만 대화로 이어 갈 수 있습니다"));
    }
    let status = run.reserve().ok_or_else(|| api_error(StatusCode::CONFLICT, STILL_WORKING))?;
    let switched = (|| {
        let old = RunSnapshot::load(run.dir())?;
        let settings = RunSettings {
            kind: RunKind::Chat,
            skills: old.settings.skills.clone(),
            engine: Some(req.engine.clone()),
            model,
            harness_name: old.settings.harness_name.clone(),
            harness: old.settings.harness.clone(),
            sop: chat_sop.clone(),
            goal: None,
            brief: old.settings.goal.clone(),
        };
        // SOP 때의 설정도 남긴다. 무엇으로 만든 결과인지 나중에 확인할 수 있다.
        std::fs::copy(run.dir().join(nexus_core::snapshot::FILE), run.dir().join("run.sop.json"))?;
        // 원격으로 시작한 실행이면 요청자를 그대로 남긴다. 없으면 대화가 된 뒤 원격에서 보이지 않는다.
        RunSnapshot::new(settings)?.with_requester(old.requested_by.clone()).save(run.dir())
    })();
    if let Err(e) = switched {
        run.release(status);
        return Err(api_error(StatusCode::CONFLICT, format!("대화로 이어 갈 수 없습니다: {e:#}")));
    }
    run.emit(EventBody::ChatContinued { sop_id: chat_sop.id.clone(), engine: req.engine.clone() });
    state.sop_runs.lock().unwrap().remove(&id);
    state.runs.lock().unwrap().remove(&id);
    // 바뀐 기록과 설정으로 다시 연다. 서버를 다시 시작했을 때와 같은 길이라 동작이 갈리지 않는다.
    let run = find_run(&state, &id)?;
    ensure_live(&state, &run).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    Ok(Json(json!({ "sessionId": id, "workspace": run.workspace().to_string_lossy(), "repo": run.repo() })))
}

/// 대기 중인 승인의 검토 자료: 열어 볼 산출물과, 앞서 반려했으면 그 뒤로 달라진 내용. 대기 중인 승인이 없으면 null.
pub(super) async fn run_review(State(state): State<Shared>, Path(id): Path<String>) -> Result<Json<Value>, ApiError> {
    let (run, ctx) = find_sop_run(&state, &id)?;
    let review = blocking(move || review::review(&run, &ctx.sop))
        .await?
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    Ok(Json(json!({ "review": review })))
}

/// 작업 폴더를 ZIP 으로 받는다.
pub(super) async fn run_archive(State(state): State<Shared>, Path(id): Path<String>) -> Result<impl IntoResponse, ApiError> {
    let run = find_run(&state, &id)?;
    let name = format!("attachment; filename=\"nexusforge-{}.zip\"", run.id);
    let data = blocking(move || export::archive(&run.workspace(), &run.files()?))
        .await?
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    let disposition = HeaderValue::from_str(&name).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("application/zip")),
            (header::CONTENT_DISPOSITION, disposition),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        data,
    ))
}

#[derive(Deserialize)]
pub(super) struct ExportRequest {
    /// 결과를 담을 폴더. 그 아래에 새 폴더를 만든다.
    path: String,
}

pub(super) async fn run_export(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(req): Json<ExportRequest>,
) -> Result<Json<Value>, ApiError> {
    let run = find_run(&state, &id)?;
    let parent = PathBuf::from(req.path.trim());
    let target = blocking(move || export::copy_to(&run.workspace(), &run.files()?, &parent, &run.id))
        .await?
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!({ "path": target.to_string_lossy() })))
}

#[derive(Deserialize)]
pub(super) struct OpenRequest {
    with: Opener,
    /// 에이전트가 만들었을 수 있는 git 저장소가 있다는 409 를 본 사람이, 그래도 편집기로 열기로 했는지.
    /// Studio 의 확인 단계에서 사람이 눌렀을 때만 보낸다.
    #[serde(default, rename = "confirmRepositories")]
    confirm_repositories: bool,
}

/// 409 에 싣는 저장소 자리의 최대 개수
const REPOSITORIES_SHOWN: usize = 20;

/// 작업 폴더를 이 PC 의 탐색기나 편집기로 연다. 여는 경로는 서버가 정하고, 요청은 프로그램만 고른다.
/// 편집기(VS Code)면 먼저 작업 폴더에서 에이전트가 만들었을 수 있는 git 저장소(`export::agent_repositories`)를 찾고,
/// 있으면 열지 않고 409 와 그 자리를 돌려준다. 사람이 확인하고 다시 보낸 요청(`confirmRepositories`)만 연다.
/// 저장소를 연결한 실행의 맨 위 `.git` 은 하네스가 만든 그대로일 때만(`RepoLink::pinned_dot_git`) 저장소로 세지 않는다.
pub(super) async fn run_open(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(req): Json<OpenRequest>,
) -> Result<Json<Value>, ApiError> {
    let run = find_run(&state, &id)?;
    if req.with == Opener::Editor && !req.confirm_repositories {
        let run = run.clone();
        let found = blocking(move || {
            let workspace = run.workspace();
            let pinned = run.repo().is_some_and(|link| link.pinned_dot_git(&workspace));
            Ok(export::agent_repositories(&workspace, pinned))
        })
        .await?
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
        if !found.is_empty() {
            let total = found.len();
            let shown: Vec<String> = found.into_iter().take(REPOSITORIES_SHOWN).collect();
            let error = format!(
                "작업 폴더에 에이전트가 만들었을 수 있는 git 저장소가 {total}곳 있어 VS Code 로 열지 않았습니다. \
VS Code 가 이 폴더를 신뢰하면 그 저장소의 설정대로 git 이 이 PC 에서 실행될 수 있습니다"
            );
            return Err((StatusCode::CONFLICT, Json(json!({ "error": error, "repositories": shown, "total": total }))));
        }
    }
    blocking(move || export::open(&run.workspace(), req.with))
        .await?
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub(super) struct PinRequest {
    pinned: bool,
}

pub(super) async fn run_pin(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(req): Json<PinRequest>,
) -> Result<Json<Value>, ApiError> {
    let run = find_run(&state, &id)?;
    history::set_pinned(run.dir(), req.pinned).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "pinned": req.pinned })))
}

/// 커밋하지 않은 변경이 있는 실행과 그 파일 수. 실행마다 git 을 부르므로 목록과 따로 묻는다. 진행 중인 실행은 뺀다.
pub(super) async fn runs_uncommitted(State(state): State<Shared>) -> Result<Json<Value>, ApiError> {
    let data = state.cfg.data.clone();
    let list = {
        let data = data.clone();
        blocking(move || Ok(history::list(&data, super::HISTORY_LIMIT)))
            .await?
            .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?
    };
    let remembered: Vec<(String, bool)> = {
        let runs = state.runs.lock().unwrap().clone();
        runs.iter().map(|(id, run)| (id.clone(), run_busy(&state, run))).collect()
    };
    let counts = blocking(move || {
        let mut counts = serde_json::Map::new();
        for item in list.into_iter().filter(|r| r.repo.is_some()) {
            if remembered.iter().any(|(id, busy)| *busy && *id == item.id) {
                continue;
            }
            let Ok(run) = Run::open(&data, &item.id) else { continue };
            let workspace = run.workspace();
            let Some(repo) = run.repo().filter(|_| workspace.is_dir()) else { continue };
            if let Ok(count @ 1..) = repo.uncommitted(&workspace) {
                counts.insert(item.id, json!(count));
            }
        }
        Ok(counts)
    })
    .await?
    .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "counts": counts })))
}
