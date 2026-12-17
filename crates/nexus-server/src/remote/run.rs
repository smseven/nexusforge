//! 원격 실행 도구의 본문: SOP·대화 시작, 지시, 멈추기. 결과는 `read::report` 와 같은 꼴의 글이다.
//!
//! 원격 요청은 경로와 하네스 설정을 정하지 못한다. 저장소와 하네스는 `remote.toml` 의 프로젝트 id 로만 고르고
//! (`workplace`), 참조 문서 폴더와 자료는 받지 않는다. 시작과 지시는 로컬 API 와 같은 함수(`begin_sop`,
//! `begin_chat`, `post_message`)를 거치므로 검사와 기록이 갈리지 않는다.

use std::path::PathBuf;
use std::sync::Arc;

use authgate::Identity;
use nexus_core::brief::BRIEF_LIMIT;
use nexus_core::config::{HarnessConfig, Runtime};
use nexus_core::engine::Run;

use super::read::report;
use super::{active_remote_runs, actor, remote_run, wait_for_change, Remote, RemoteError};
use crate::{begin_chat, begin_sop, post_message, ApiError, ChatStart, Shared, SopStart};

type Reply = Result<String, String>;

/// `start_sop` 의 입력(설계서 7절). 경로와 하네스는 없다.
pub(crate) struct SopRequest {
    pub sop_id: String,
    pub goal: String,
    pub project: Option<String>,
    pub engine: Option<String>,
    pub model: Option<String>,
    pub skip_steps: Vec<String>,
}

/// `start_chat` 의 입력(설계서 7절). 경로와 하네스는 없다.
pub(crate) struct ChatRequest {
    pub engine: String,
    pub project: Option<String>,
    pub model: Option<String>,
    pub brief: Option<String>,
}

/// 로컬 API 의 오류를 글로. 로컬 API 와 같은 이유를 그대로 보여 준다(경로는 `Nexus::done` 이 지운다).
fn api_text((_, body): ApiError) -> String {
    body.0["error"].as_str().unwrap_or("요청을 처리하지 못했습니다").to_string()
}

fn remote_of(state: &Shared) -> Result<&Remote, String> {
    state.remote.as_ref().ok_or_else(|| "원격 접속이 꺼져 있습니다".to_string())
}

/// 사람이 준 값을 오류에 다시 보여 줄 때: 한 줄, 80자까지
fn shown(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(80).collect()
}

/// 요청이 고른 작업 자리: 원본 저장소, 하네스, 하네스 이름. 프로젝트가 없으면 빈 작업 폴더와 루트의 harness.toml.
/// 프로젝트 목록은 요청마다 다시 읽는다. 없는 프로젝트는 거절한다(실행을 만들지 않는다).
fn workplace(state: &Shared, project: Option<&str>) -> Result<(Option<PathBuf>, Option<HarnessConfig>, String), String> {
    let Some(id) = project.map(str::trim).filter(|id| !id.is_empty()) else {
        return Ok((None, None, "project".into()));
    };
    let root = &state.cfg.root;
    let projects = nexus_core::remote::projects(root).map_err(|e| {
        eprintln!("원격 시작: remote.toml 을 읽지 못했습니다: {e:#}");
        "remote.toml 의 프로젝트 목록에 오류가 있습니다. 이 PC 의 운영자에게 알려 주세요.".to_string()
    })?;
    let project = projects
        .into_iter()
        .find(|p| p.id == id)
        .ok_or_else(|| format!("프로젝트 '{}' 이(가) 없습니다. list_projects 로 확인하세요", shown(id)))?;
    let harness = project.harness(root).map_err(|e| {
        eprintln!("원격 시작: 프로젝트 {} 의 하네스를 읽지 못했습니다: {e:#}", project.id);
        format!("프로젝트 '{}' 의 하네스 설정을 읽을 수 없습니다. 이 PC 의 운영자에게 알려 주세요.", project.id)
    })?;
    let name = project.preset.clone().unwrap_or_else(|| "project".into());
    Ok((Some(project.repo_path), Some(harness), name))
}

/// 하네스가 호스트에서 명령을 실행하면(`runtime = "host"`) 원격 팀원의 지시가 이 PC 에서 그대로 실행되고,
/// 에이전트가 이 PC 의 로컬 API 에 닿을 수 있다. `remote.toml` 의 `allow_host_runtime = true` 일 때만 받는다.
/// 시작할 때는 쓸 하네스로, 지시·재작업할 때는 실행 설정 스냅샷의 하네스로 본다(설정을 끄면 기존 실행에도 바로 적용된다).
pub(crate) fn host_runtime_allowed(state: &Shared, harness: &HarnessConfig) -> Result<(), String> {
    let allowed = state.remote.as_ref().is_some_and(|remote| remote.config.allow_host_runtime);
    if harness.sandbox.runtime == Runtime::Host && !allowed {
        return Err("이 하네스는 명령을 컨테이너가 아닌 이 PC 에서 바로 실행합니다(runtime = \"host\"). \
원격 요청으로는 이런 실행을 시작하거나 이어 갈 수 없습니다. 이 PC 의 운영자에게 Docker 하네스를 쓰게 하거나 \
remote.toml 의 allow_host_runtime 을 확인해 달라고 하세요."
            .into());
    }
    Ok(())
}

/// 실행 설정 스냅샷의 하네스로 `host_runtime_allowed` 를 본다. 스냅샷을 읽을 수 없으면 거절한다.
pub(crate) fn frozen_runtime_allowed(state: &Shared, run: &Run) -> Result<(), String> {
    let snapshot = nexus_core::snapshot::RunSnapshot::load(run.dir()).map_err(|e| {
        eprintln!("원격: 실행 {} 의 설정 스냅샷을 읽지 못했습니다: {e:#}", run.id);
        "이 실행의 하네스 설정을 읽을 수 없어 이어 갈 수 없습니다".to_string()
    })?;
    host_runtime_allowed(state, &snapshot.settings.harness)
}

/// 프로젝트가 정하지 않았으면 루트의 harness.toml 을 읽어, 시작에 쓸 하네스를 정한다.
fn resolved_harness(state: &Shared, harness: Option<HarnessConfig>) -> Result<HarnessConfig, String> {
    match harness {
        Some(harness) => Ok(harness),
        None => HarnessConfig::load(&state.cfg.root).map_err(|e| {
            eprintln!("원격 시작: harness.toml 을 읽지 못했습니다: {e:#}");
            "이 PC 의 하네스 설정(harness.toml)을 읽을 수 없습니다. 이 PC 의 운영자에게 알려 주세요.".to_string()
        }),
    }
}

/// 원격으로 시작해 일하고 있는 실행이 상한에 닿았으면 거절한다.
pub(super) fn within_limit(state: &Shared, remote: &Remote) -> Result<(), String> {
    let max = remote.config.max_active_runs;
    let active = active_remote_runs(state);
    if active >= max {
        return Err(format!(
            "원격으로 시작해 진행 중인 실행이 {active}개로 상한({max}개, remote.toml 의 max_active_runs)에 닿았습니다. \
승인을 기다리는 실행도 진행 중으로 셉니다. 승인 페이지에서 답하거나 실행을 멈추면 자리가 납니다. \
진행 중인 실행이 끝나거나 멈춘 뒤에 다시 하세요."
        ));
    }
    Ok(())
}

/// 호출한 계정이 원격으로 시작해 지우지 않은 실행이 상한에 닿았으면 새 실행을 거절한다. 실행 기록 폴더를 세므로
/// 서버를 다시 시작해도 같다. `remote.starting` 을 쥔 채 불러, 센 뒤 시작하기까지 다른 시작이 끼어들지 않게 한다
/// (실행은 `run.json` 을 남긴 뒤에야 시작된 것으로 돌아오므로, 다음 차례는 그것까지 센다).
fn within_stored_limit(state: &Shared, remote: &Remote, who: &Identity) -> Result<(), String> {
    let max = remote.config.max_stored_runs;
    let stored = nexus_core::history::count_requested_by(&state.cfg.data, &who.account_id);
    if stored >= max {
        return Err(format!(
            "이 계정이 원격으로 시작해 남아 있는 실행이 {stored}개로 상한({max}개, remote.toml 의 max_stored_runs)에 닿아 새 실행을 시작하지 않습니다. \
이 PC 의 운영자가 Studio 의 지난 실행 목록에서 오래된 실행을 지우면 다시 시작할 수 있습니다. 이미 있는 실행에는 계속 지시할 수 있습니다."
        ));
    }
    Ok(())
}

/// 호출한 사람이 시작한 원격 실행. 다른 사람의 실행이면 거절한다.
fn owned(state: &Shared, id: &str, who: &Identity) -> Result<Arc<Run>, String> {
    let (run, by) = remote_run(state, id).map_err(|e| e.text())?;
    if by.account_id != who.account_id {
        return Err(RemoteError::Forbidden("이 실행을 시작한 사람만 지시하거나 멈출 수 있습니다".into()).text());
    }
    Ok(run)
}

fn last_seq(run: &Run) -> u64 {
    run.events().last().map(|e| e.seq).unwrap_or(0)
}

pub(crate) async fn start_sop(state: &Shared, who: &Identity, request: SopRequest) -> Reply {
    let remote = remote_of(state)?;
    let (repo_path, harness, harness_name) = workplace(state, request.project.as_deref())?;
    let harness = resolved_harness(state, harness)?;
    host_runtime_allowed(state, &harness)?;
    let _one_at_a_time = remote.starting.lock().await;
    within_limit(state, remote)?;
    within_stored_limit(state, remote, who)?;
    let run = begin_sop(state, SopStart {
        sop_id: request.sop_id,
        goal: request.goal,
        harness: Some(harness),
        harness_name,
        engine: request.engine.filter(|e| !e.trim().is_empty()),
        model: request.model,
        repo_path,
        reference_path: None,
        skip_steps: request.skip_steps,
        attachments: Vec::new(),
        requested_by: Some(actor(who)),
    })
    .await
    .map_err(api_text)?;
    Ok(report(state, &run, 0))
}

pub(crate) async fn start_chat(state: &Shared, who: &Identity, request: ChatRequest) -> Reply {
    let remote = remote_of(state)?;
    let (repo_path, harness, harness_name) = workplace(state, request.project.as_deref())?;
    let harness = resolved_harness(state, harness)?;
    host_runtime_allowed(state, &harness)?;
    // 지시를 기다리는 대화는 진행 중으로 세지 않으므로 시작은 `max_active_runs` 와 상관없다. 남겨 둔 실행의 상한
    // (`max_stored_runs`)만 본다. 시작과 지시가 섞이지 않게 차례를 지킨다.
    let _one_at_a_time = remote.starting.lock().await;
    within_stored_limit(state, remote, who)?;
    let session = begin_chat(state, ChatStart {
        engine: request.engine,
        model: request.model,
        harness: Some(harness),
        harness_name,
        repo_path,
        brief: request.brief,
        reference_path: None,
        requested_by: Some(actor(who)),
    })
    .await
    .map_err(api_text)?;
    Ok(report(state, &session.run, 0))
}

pub(crate) async fn send_message(state: &Shared, who: &Identity, id: &str, text: String, wait_seconds: u64) -> Reply {
    let remote = remote_of(state)?;
    let run = owned(state, id, who)?;
    if state.sop_runs.lock().unwrap().contains_key(&run.id) {
        return Err("SOP 실행에는 지시를 보낼 수 없습니다. start_chat 으로 대화를 시작하세요".into());
    }
    let length = text.trim().chars().count();
    if length > BRIEF_LIMIT {
        return Err(format!("지시가 너무 깁니다({length}자). {BRIEF_LIMIT}자 이하로 줄이세요"));
    }
    frozen_runtime_allowed(state, &run)?;
    let before = last_seq(&run);
    {
        let _one_at_a_time = remote.starting.lock().await;
        within_limit(state, remote)?;
        post_message(state, &run.id, text, Vec::new(), Some(actor(who))).await.map_err(api_text)?;
    }
    wait_for_change(state, &run.id, before, wait_seconds).await.map_err(|e| e.text())?;
    Ok(report(state, &run, before))
}

/// 진행 중인 SOP 는 다음 안전한 지점에서 멈추고(`run.stopped`), 대화는 처리 중인 지시를 끊는다. 로컬과 같은 동작이다.
/// 누가 멈췄는지는 이벤트에 칸이 없으므로(대화 중지는 이벤트도 없다) 계정 감사 기록에 실행 id 만 적는다.
pub(crate) async fn stop_run(state: &Shared, who: &Identity, id: &str) -> Reply {
    let remote = remote_of(state)?;
    let run = owned(state, id, who)?;
    let before = last_seq(&run);
    let chat = state.chats.lock().unwrap().get(&run.id).cloned();
    match chat {
        Some(chat) => chat.stop(),
        None => {
            if !run.request_stop() {
                return Err("진행 중인 실행이 아니거나 이미 중단을 요청했습니다".into());
            }
        }
    }
    remote.gate.audit("run.stopped", Some(&who.account_id), Some(&run.id));
    Ok(report(state, &run, before))
}
