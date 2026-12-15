//! 실행 밖의 도구 API: 장기 메모리, 프로젝트 브리프(초안, 파일), 엔진 점검과 모델 목록, 실행 통계.

use std::path::PathBuf;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use nexus_core::brief::BriefSections;
use nexus_core::brief_draft;
use nexus_core::brief_file::{self, BriefFile, Saved};
use nexus_core::engines::{self, load_engines, ModelChoice};
use nexus_core::memory::{MemoryStore, Scope};
use nexus_core::stats;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{api_error, cli_model, find_run, ApiError, Shared};

fn bad(e: anyhow::Error) -> ApiError {
    api_error(StatusCode::BAD_REQUEST, format!("{e:#}"))
}

fn failed(e: anyhow::Error) -> ApiError {
    api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
}

/// 어느 저장소의 메모를 볼지. 실행 id 를 주면 그 실행이 연결한 저장소, 아니면 적어 둔 저장소 경로다.
#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct MemoryTarget {
    run: Option<String>,
    repo: Option<String>,
    /// 지우거나 옮길 때: 메모가 지금 있는 범위
    scope: Scope,
}

fn repo_source(state: &Shared, target: &MemoryTarget) -> Result<Option<String>, ApiError> {
    if let Some(id) = target.run.as_deref().filter(|id| !id.is_empty()) {
        return Ok(find_run(state, id)?.repo().map(|link| link.source.clone()));
    }
    // 실행은 git 이 알려 준 최상위 경로로 메모를 나눈다. 적어 둔 경로도 같은 경로로 바꿔 찾는다.
    let Some(path) = target.repo.as_deref().map(str::trim).filter(|p| !p.is_empty()) else { return Ok(None) };
    Ok(nexus_core::repo::inspect(&PathBuf::from(path)).ok().map(|info| info.source))
}

/// 장기 메모리 목록: 모든 프로젝트에 쓰는 것과, 저장소를 주면 그 저장소에서만 쓰는 것.
pub(super) async fn memory_list(State(state): State<Shared>, Query(q): Query<MemoryTarget>) -> Result<Json<Value>, ApiError> {
    let source = repo_source(&state, &q)?;
    let tagged = |store: MemoryStore, scope: &str| -> Vec<Value> {
        store
            .list()
            .iter()
            .map(|entry| {
                let mut value = json!(entry);
                value["scope"] = json!(scope);
                value
            })
            .collect()
    };
    let mut entries = tagged(MemoryStore::new(&state.cfg.data), "global");
    if let Some(source) = &source {
        entries.extend(tagged(MemoryStore::for_repo(&state.cfg.data, source), "repo"));
    }
    Ok(Json(json!({ "entries": entries, "repo": source })))
}

fn store_of(state: &Shared, source: Option<&str>, scope: Scope) -> Result<MemoryStore, ApiError> {
    MemoryStore::scoped(&state.cfg.data, source, scope)
        .ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "저장소를 연결한 실행에서만 저장소 메모를 쓸 수 있습니다"))
}

pub(super) async fn memory_delete(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(target): Json<MemoryTarget>,
) -> Result<Json<Value>, ApiError> {
    let source = repo_source(&state, &target)?;
    if store_of(&state, source.as_deref(), target.scope)?.remove(&id).map_err(failed)? {
        Ok(Json(json!({ "ok": true })))
    } else {
        Err(api_error(StatusCode::NOT_FOUND, "메모를 찾을 수 없습니다"))
    }
}

/// 메모를 다른 범위로 옮긴다(전역 ↔ 이 저장소).
pub(super) async fn memory_move(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(target): Json<MemoryTarget>,
) -> Result<Json<Value>, ApiError> {
    let source = repo_source(&state, &target)?;
    let other = if target.scope == Scope::Global { Scope::Repo } else { Scope::Global };
    let (from, to) = (store_of(&state, source.as_deref(), target.scope)?, store_of(&state, source.as_deref(), other)?);
    if from.move_to(&id, &to).map_err(bad)? {
        Ok(Json(json!({ "scope": other })))
    } else {
        Err(api_error(StatusCode::NOT_FOUND, "메모를 찾을 수 없습니다"))
    }
}

#[derive(Deserialize)]
pub(super) struct DraftRequest {
    engine: String,
    #[serde(default)]
    model: Option<String>,
    idea: String,
    /// 고른 템플릿으로 채워진 지금의 칸. 초안이 이것을 바탕으로 한다.
    #[serde(default)]
    fields: BriefSections,
}

/// 엔진에게 브리프 초안을 받는다. 화면의 칸을 채우는 데만 쓰고 아무 데도 저장하지 않는다.
pub(super) async fn brief_draft(State(state): State<Shared>, Json(req): Json<DraftRequest>) -> Result<Json<Value>, ApiError> {
    let model = cli_model(&state, &req.engine, req.model.as_deref()).map_err(bad)?;
    let draft = brief_draft::draft(model.as_ref(), &req.idea, &req.fields)
        .await
        .map_err(|e| api_error(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    Ok(Json(json!({ "summary": draft.summary, "fields": draft.sections })))
}

#[derive(Deserialize)]
pub(super) struct NumberRequest {
    prd: String,
}

/// PRD 의 인수 조건에 요구사항 ID(`AC-1:` …)를 붙인다. 엔진을 부르지 않는다.
pub(super) async fn brief_number(Json(req): Json<NumberRequest>) -> Json<Value> {
    let (prd, added) = brief_draft::number_requirements(&req.prd);
    let total = nexus_core::requirements::extract(&prd).len();
    Json(json!({ "prd": prd, "added": added, "total": total }))
}

#[derive(Deserialize)]
pub(super) struct BriefPath {
    path: String,
}

pub(super) async fn brief_load(Json(req): Json<BriefPath>) -> Result<Json<Value>, ApiError> {
    let brief = brief_file::load(&PathBuf::from(req.path.trim())).map_err(bad)?;
    Ok(Json(json!({ "brief": brief, "file": brief_file::FILE })))
}

#[derive(Deserialize)]
pub(super) struct BriefSave {
    path: String,
    brief: BriefFile,
    #[serde(default)]
    overwrite: bool,
}

/// 브리프를 폴더의 `.nexus-brief.md` 로 저장한다. 내용이 다른 파일이 있으면 409 와 `exists` 를 돌려준다.
pub(super) async fn brief_save(Json(req): Json<BriefSave>) -> Result<Json<Value>, ApiError> {
    match brief_file::save(&PathBuf::from(req.path.trim()), &req.brief, req.overwrite).map_err(bad)? {
        Saved::Done(path) => Ok(Json(json!({ "path": path.to_string_lossy() }))),
        Saved::Exists => Err((
            StatusCode::CONFLICT,
            Json(json!({ "error": format!("{} 이(가) 이미 있습니다. 덮어쓸까요?", brief_file::FILE), "exists": true })),
        )),
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct CheckRequest {
    model: Option<String>,
}

/// 엔진을 점검한다: CLI 설치, 버전, 짧은 시험 호출. 시험 호출은 구독 사용량을 조금 쓴다.
pub(super) async fn engine_check(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(req): Json<CheckRequest>,
) -> Result<Json<Value>, ApiError> {
    let spec = load_engines(&state.cfg.root)
        .map_err(bad)?
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, format!("엔진 '{id}' 을(를) 찾을 수 없습니다")))?
        .with_model(req.model.as_deref())
        .map_err(bad)?;
    let cwd = state.cfg.data.join("engine-cwd");
    std::fs::create_dir_all(&cwd).map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!(engines::check(&spec, &cwd).await)))
}

/// 엔진에 모델을 추가한다. 명령은 바꿀 수 없고 `[[engine.model]]` 항목만 더한다.
pub(super) async fn model_add(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(model): Json<ModelChoice>,
) -> Result<Json<Value>, ApiError> {
    engines::add_model(&state.cfg.root, &id, &model).map_err(bad)?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub(super) struct ModelId {
    id: String,
}

pub(super) async fn model_remove(
    State(state): State<Shared>,
    Path(id): Path<String>,
    Json(model): Json<ModelId>,
) -> Result<Json<Value>, ApiError> {
    engines::remove_model(&state.cfg.root, &id, &model.id).map_err(bad)?;
    Ok(Json(json!({ "ok": true })))
}

pub(super) async fn stats_get(State(state): State<Shared>) -> Result<Json<Value>, ApiError> {
    let data = state.cfg.data.clone();
    let dashboard = tokio::task::spawn_blocking(move || stats::dashboard(&data))
        .await
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!(dashboard)))
}
