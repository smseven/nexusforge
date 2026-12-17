//! 원격 승인 페이지(`/approve/{id}`). 그 실행을 시작한 팀원이 브라우저에서 승인하거나 반려하고, 반려로 끝난 실행을
//! 다시 시킨다. 올리기 페이지(`/publish/{id}`, `publish.rs`)도 여기의 경로와 도우미를 같이 쓴다.
//!
//! 쿠키 세션(`authgate::Session`)과 CSRF 토큰만 받는다. bearer 토큰으로는 세션이 만들어지지 않으므로 에이전트는 이
//! 페이지에 닿지 못한다. 페이지는 authgate 의 틀(`Gate::page`)로 그려 CSP 와 보안 헤더가 authgate 의 것 그대로다.
//! 화면에 넣는 값은 모두 이 PC 의 경로를 지운 뒤(`scrub`, `hide_source`) 이스케이프한다. 에이전트가 쓴 HTML(디자인
//! 시안)은 그리지 않고 원본 글만 `<pre>` 로 보여 준다.

use std::io::Read as _;
use std::sync::Arc;
use std::time::Duration;

use authgate::{escape, Gate, Session};
use axum::extract::rejection::FormRejection;
use axum::extract::{FromRef, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Form, Router};
use nexus_core::engine::Run;
use nexus_core::guardrails;
use nexus_core::model::{DesignPreview, EventBody, RunEvent, RunStatus};
use nexus_core::review;
use nexus_core::snapshot::RunSnapshot;
use serde::Deserialize;

use super::read::{harness_of, hide_source, is_simulated, CONTENT_LIMIT};
use super::{account_actor, publish, remote_run, run, scrub, summary};
use crate::{answer_approval, begin_resume, ApiError, Shared, REASON_LIMIT};

/// 페이지에 보여 주는 최근 기록 줄 수
const RECENT_LINES: usize = 40;
/// 반려한 뒤 실행이 실패로 끝나기를 기다리는 최대 시간. 돌아간 페이지가 바로 "다시 시키기"를 보이게 한다.
const SETTLE: Duration = Duration::from_secs(5);

/// 페이지 핸들러의 상태. `Session` 추출기는 `Gate` 를 상태에서 꺼낸다.
#[derive(Clone)]
pub(super) struct Pages {
    pub(super) state: Shared,
    pub(super) gate: Gate,
}

impl FromRef<Pages> for Gate {
    fn from_ref(pages: &Pages) -> Gate {
        pages.gate.clone()
    }
}

/// 승인·올리기 페이지 경로. 공개 라우터가 `host_guard` 를 씌우기 전에 합친다. `Gate::protect`(bearer) 아래에 두지 않는다.
pub(crate) fn router(state: Shared, gate: Gate) -> Router {
    Router::new()
        .route("/approve/{id}", get(page).post(answer))
        .route("/approve/{id}/rework", get(to_approve).post(rework))
        .route("/publish/{id}", get(publish::page).post(publish::publish))
        .route("/publish/{id}/push", get(to_publish).post(publish::push))
        .with_state(Pages { state, gate })
}

/// POST 만 받는 경로를 GET 으로 열면(로그인한 뒤 `next` 로 돌아온 경우) 그 페이지로 보낸다.
async fn to_approve(Path(id): Path<String>) -> Response {
    parent_page("/approve", &id)
}

async fn to_publish(Path(id): Path<String>) -> Response {
    parent_page("/publish", &id)
}

fn parent_page(base: &str, id: &str) -> Response {
    if !nexus_core::engine::is_run_id(id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    Redirect::to(&format!("{base}/{id}")).into_response()
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct AnswerForm {
    csrf: String,
    step_id: String,
    /// 페이지가 보여 준 승인 요청(`approval.requested`)의 이벤트 번호. 그 뒤에 요청이 바뀌었으면 답하지 않는다.
    seq: String,
    /// `approve` 또는 `reject`
    decision: String,
    reason: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ReworkForm {
    csrf: String,
}

pub(super) fn message(gate: &Gate, status: StatusCode, title: &str, text: &str) -> Response {
    let mut response = gate.page(title, &format!("<p>{}</p>", escape(text)));
    *response.status_mut() = status;
    response
}

pub(super) fn bad_request(gate: &Gate) -> Response {
    message(gate, StatusCode::BAD_REQUEST, "잘못된 요청", "요청을 읽지 못했습니다. 페이지를 새로 열고 다시 시도하세요.")
}

pub(super) fn csrf_failed(gate: &Gate) -> Response {
    let text = "보안 확인에 실패했습니다. 페이지를 새로 열고 다시 시도하세요.";
    message(gate, StatusCode::FORBIDDEN, "요청을 받을 수 없습니다", text)
}

/// 로컬 API 와 같은 검사의 거절을 페이지로. 이유에 섞인 이 PC 의 경로는 지운다.
pub(super) fn refused(pages: &Pages, run: &Run, (status, body): ApiError) -> Response {
    let text = body.0["error"].as_str().unwrap_or("요청을 처리하지 못했습니다").to_string();
    let text = hide_source(scrub(&pages.state, text), run);
    message(&pages.gate, status, "요청을 받을 수 없습니다", &text)
}

/// 원격으로 시작했고 이 세션의 계정이 시작한 실행. 로컬에서 시작한 실행과 없는 실행은 404, 다른 팀원의 실행은 403.
pub(super) fn owned(pages: &Pages, id: &str, session: &Session) -> Result<Arc<Run>, Response> {
    let gate = &pages.gate;
    let Ok((run, by)) = remote_run(&pages.state, id) else {
        let text = "실행을 찾을 수 없습니다. 원격으로 시작한 실행만 이 페이지에서 볼 수 있습니다.";
        return Err(message(gate, StatusCode::NOT_FOUND, "찾을 수 없습니다", text));
    };
    if by.account_id != session.account.id {
        let text = "이 실행을 시작한 사람만 이 페이지를 열고 답할 수 있습니다.";
        return Err(message(gate, StatusCode::FORBIDDEN, "볼 수 없습니다", text));
    }
    Ok(run)
}

/// 실행을 바꿀 수 있는 역할. 보는 사람(`viewer`)은 읽기만 한다.
const ACTING_ROLE: &str = "member";

/// 이 세션의 계정이 승인·반려, 다시 시키기, 커밋·올리기를 할 수 있는 역할인지
pub(super) fn can_act(session: &Session) -> bool {
    session.account.role == ACTING_ROLE
}

/// 실행을 바꾸는 POST 의 대상: `owned` 에 더해 계정의 역할이 `member` 여야 한다. 실행을 시작한 뒤 `viewer` 로
/// 바뀐 계정은 자기 실행이어도 403 이다(멈춘 계정은 세션이 먼저 막는다).
pub(super) fn owned_to_act(pages: &Pages, id: &str, session: &Session) -> Result<Arc<Run>, Response> {
    let run = owned(pages, id, session)?;
    if !can_act(session) {
        let text = "보는 사람(viewer) 계정은 승인·반려, 다시 시키기, 커밋·올리기를 할 수 없습니다. 이 PC 의 운영자에게 역할을 확인하세요.";
        return Err(message(&pages.gate, StatusCode::FORBIDDEN, "할 수 없습니다", text));
    }
    Ok(run)
}

/// 읽기만 할 수 있는 계정에게 보이는 안내
pub(super) const READ_ONLY_NOTICE: &str =
    "<p class=\"unverified\">이 계정은 보는 사람(viewer) 역할이라 이 페이지를 읽기만 할 수 있습니다. 버튼은 보이지 않습니다.</p>";

/// 화면에 넣을 값: 이 PC 의 경로를 지운 뒤 이스케이프한다.
pub(super) fn clean(state: &Shared, run: &Run, text: &str) -> String {
    escape(&hide_source(scrub(state, text.to_string()), run))
}

fn back_to(run: &Run) -> Response {
    Redirect::to(&format!("/approve/{}", run.id)).into_response()
}

async fn page(State(pages): State<Pages>, Path(id): Path<String>, session: Session) -> Response {
    let run = match owned(&pages, &id, &session) {
        Ok(run) => run,
        Err(response) => return response,
    };
    let body = render(&pages, &run, &session).await;
    pages.gate.page("실행 승인", &body)
}

async fn answer(
    State(pages): State<Pages>,
    Path(id): Path<String>,
    session: Session,
    form: Result<Form<AnswerForm>, FormRejection>,
) -> Response {
    let Ok(Form(form)) = form else { return bad_request(&pages.gate) };
    if !session.check_csrf(&form.csrf) {
        return csrf_failed(&pages.gate);
    }
    let run = match owned_to_act(&pages, &id, &session) {
        Ok(run) => run,
        Err(response) => return response,
    };
    let approved = match form.decision.as_str() {
        "approve" => true,
        "reject" => false,
        _ => return bad_request(&pages.gate),
    };
    // 본 요청에만 답한다. 반려 뒤 다시 요청됐거나(같은 단계라도) 이미 답한 요청이면 거절한다.
    let seen = pending_request(&run.events()).is_some_and(|(step, seq)| step == form.step_id && form.seq.trim().parse::<u64>().ok() == Some(seq));
    if !seen {
        let text = "이 페이지를 연 뒤에 승인 요청이 바뀌었거나 이미 답했습니다. 페이지를 새로 열어 지금 요청을 확인하세요.";
        return message(&pages.gate, StatusCode::CONFLICT, "답할 수 없습니다", text);
    }
    // 승인에는 사유를 싣지 않는다(로컬 Studio 도 반려에만 사유를 받는다).
    let reason = (!approved).then_some(form.reason);
    if let Err(e) = answer_approval(&run, &form.step_id, approved, reason, Some(account_actor(&session.account))) {
        return refused(&pages, &run, e);
    }
    if !approved {
        settle(&run).await;
    }
    back_to(&run)
}

async fn rework(
    State(pages): State<Pages>,
    Path(id): Path<String>,
    session: Session,
    form: Result<Form<ReworkForm>, FormRejection>,
) -> Response {
    let Ok(Form(form)) = form else { return bad_request(&pages.gate) };
    if !session.check_csrf(&form.csrf) {
        return csrf_failed(&pages.gate);
    }
    let run = match owned_to_act(&pages, &id, &session) {
        Ok(run) => run,
        Err(response) => return response,
    };
    if rejected_end(&run).is_none() {
        let text = "반려로 끝난 실행만 다시 시킬 수 있습니다. 페이지를 새로 열어 지금 상태를 확인하세요.";
        return message(&pages.gate, StatusCode::CONFLICT, "다시 시킬 수 없습니다", text);
    }
    // 실행 설정 스냅샷의 하네스가 호스트 실행이면 `allow_host_runtime` 없이는 다시 시키지 않는다.
    if let Err(text) = run::frozen_runtime_allowed(&pages.state, &run) {
        return message(&pages.gate, StatusCode::FORBIDDEN, "다시 시킬 수 없습니다", &text);
    }
    let Some(remote) = pages.state.remote.as_ref() else {
        return message(&pages.gate, StatusCode::SERVICE_UNAVAILABLE, "다시 시킬 수 없습니다", "원격 접속이 꺼져 있습니다");
    };
    // 다시 시킨 실행도 진행 중으로 센다. 시작·지시와 같은 차례를 지키고 `max_active_runs` 를 넘기지 않는다.
    let _one_at_a_time = remote.starting.lock().await;
    if let Err(text) = run::within_limit(&pages.state, remote) {
        return message(&pages.gate, StatusCode::CONFLICT, "다시 시킬 수 없습니다", &text);
    }
    // 로컬 Studio 의 재개(`resume_run`)와 같은 길이다. 재작업 단계부터 다시 하고, 누른 사람을 `run.resumed` 에 남긴다.
    if let Err(e) = begin_resume(&pages.state, &run.id, Some(account_actor(&session.account))) {
        return refused(&pages, &run, e);
    }
    back_to(&run)
}

/// 지금 답을 기다리는 승인 요청: (단계 id, 그 요청 이벤트의 번호).
fn pending_request(events: &[RunEvent]) -> Option<(String, u64)> {
    let step = summary::pending_approval(events)?;
    let seq = events.iter().rev().find_map(|e| match &e.body {
        EventBody::ApprovalRequested { step_id, .. } if *step_id == step => Some(e.seq),
        _ => None,
    })?;
    Some((step, seq))
}

/// 반려한 뒤 실행이 실패로 끝나기를 잠깐 기다린다.
async fn settle(run: &Run) {
    let deadline = tokio::time::Instant::now() + SETTLE;
    while run.status() == RunStatus::Running && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 반려로 끝난 실행이면 그 반려 사유. 반려한 뒤 승인·재개·멈춤·완료·되돌리기가 있었거나 실패로 끝나지 않았으면 None.
fn rejected_end(run: &Run) -> Option<Option<String>> {
    if run.status() != RunStatus::Failed {
        return None;
    }
    let mut rejected = None;
    for event in run.events() {
        match event.body {
            EventBody::ApprovalResolved { approved: false, reason, .. } => rejected = Some(reason),
            EventBody::ApprovalResolved { .. }
            | EventBody::RunResumed { .. }
            | EventBody::RunStopped { .. }
            | EventBody::RunCompleted {}
            | EventBody::CheckpointRestored { .. } => rejected = None,
            _ => {}
        }
    }
    rejected
}

/// 이 단계의 승인 요청에 대한 마지막 답이 반려였으면 그 사유(없으면 빈 글).
fn last_rejection(events: &[RunEvent], step: &str) -> Option<String> {
    events.iter().rev().find_map(|event| match &event.body {
        EventBody::ApprovalResolved { step_id, approved, reason, .. } if step_id == step => {
            Some((!approved).then(|| reason.clone().unwrap_or_default()))
        }
        _ => None,
    })?
}

pub(super) fn status_label(status: &str) -> &'static str {
    match status {
        "running" => "진행 중",
        "waiting_approval" => "승인 대기",
        "idle" => "다음 지시를 기다림",
        "completed" => "완료",
        "failed" => "실패",
        _ => "멈춤",
    }
}

/// 시안 하나의 원본 글. 경로는 그 실행의 하네스로 확인한 뒤에만 연다(작업 폴더 밖, 링크, 보호 경로는 읽지 않는다).
fn preview_source(run: &Run, preview: &DesignPreview) -> Result<(String, bool), &'static str> {
    let config = harness_of(run).map_err(|_| "이 실행의 하네스 설정을 읽을 수 없어 보여 줄 수 없습니다")?;
    let target = guardrails::resolve(&config, &run.workspace(), &preview.path).map_err(|_| "읽을 수 없는 경로입니다")?;
    let file = std::fs::File::open(target).map_err(|_| "아직 파일이 없습니다")?;
    let size = file.metadata().map_err(|_| "파일을 읽을 수 없습니다")?.len();
    let mut bytes = Vec::new();
    file.take(CONTENT_LIMIT as u64).read_to_end(&mut bytes).map_err(|_| "파일을 읽을 수 없습니다")?;
    Ok((String::from_utf8_lossy(&bytes).into_owned(), size > bytes.len() as u64))
}

/// 페이지 본문. 승인을 기다리면 단계, 검토 자료, 시안 원본, 승인·반려 폼을, 아니면 지금 상태를 보여 준다.
async fn render(pages: &Pages, run: &Arc<Run>, session: &Session) -> String {
    let state = &pages.state;
    let clean = |text: &str| clean(state, run, text);
    let id = escape(&run.id);
    let csrf = format!(r#"<input type="hidden" name="csrf" value="{}">"#, escape(&session.csrf));
    let events = run.events();
    let snapshot = RunSnapshot::load(run.dir()).ok();
    let status = summary::status(state, run);
    let started = events.iter().find_map(|e| match &e.body {
        EventBody::RunStarted { goal, requested_by, .. } => Some((goal.clone(), requested_by.clone())),
        _ => None,
    });
    let goal = snapshot.as_ref().and_then(|s| s.settings.goal.clone()).or_else(|| started.as_ref().map(|s| s.0.clone()));
    let by = snapshot.as_ref().and_then(|s| s.requested_by.clone()).or_else(|| started.and_then(|s| s.1));

    let mut out = Vec::new();
    if is_simulated(run) {
        out.push(
            "<p class=\"unverified\">시뮬레이션 에이전트: 정해진 대본으로 도는 실행입니다. 아래 기록과 파일은 실제 AI 엔진의 결과가 아닙니다.</p>"
                .to_string(),
        );
    }
    let by = by.map(|a| clean(&a.name)).unwrap_or_default();
    out.push(format!(
        "<dl><dt>실행</dt><dd><code>{id}</code></dd><dt>요청</dt><dd>{by}</dd><dt>상태</dt><dd>{}</dd></dl>",
        status_label(status)
    ));
    if let Some(goal) = goal {
        out.push(format!("<h2>목표</h2>\n<pre>{}</pre>", clean(&goal)));
    }

    let pending = summary::pending_approval(&events).filter(|_| status == "waiting_approval");
    let acting = can_act(session);
    if !acting {
        out.push(READ_ONLY_NOTICE.to_string());
    }
    if let Some(step_id) = pending {
        let sop = snapshot.as_ref().map(|s| s.settings.sop.clone());
        let step = sop.as_ref().and_then(|sop| sop.steps.iter().find(|s| s.id == step_id).cloned());
        let (summary_text, previews) = events
            .iter()
            .rev()
            .find_map(|e| match &e.body {
                EventBody::ApprovalRequested { step_id: asked, summary, design_previews, .. } if *asked == step_id => {
                    Some((summary.clone(), design_previews.clone()))
                }
                _ => None,
            })
            .unwrap_or_default();
        let title = step.as_ref().map(|s| s.title.clone()).unwrap_or_else(|| step_id.clone());
        out.push(format!("<h2>승인 요청: {} (<code>{}</code>)</h2>", clean(&title), escape(&step_id)));
        if !summary_text.trim().is_empty() {
            out.push(format!("<pre>{}</pre>", clean(&summary_text)));
        }
        if let Some(reason) = last_rejection(&events, &step_id) {
            let reason = if reason.is_empty() { "(사유 없음)".to_string() } else { clean(&reason) };
            out.push(format!("<h2>앞서 반려한 사유</h2>\n<pre>{reason}</pre>"));
        }

        // 검토 자료와 시안 원본은 파일을 읽으므로 블로킹 작업으로 만든다.
        let material = {
            let run = run.clone();
            tokio::task::spawn_blocking(move || {
                let review = sop.map(|sop| review::review(&run, &sop));
                let sources: Vec<_> = previews.iter().map(|p| (p.clone(), preview_source(&run, p))).collect();
                (review, sources)
            })
            .await
        };
        let (review, sources) = match material {
            Ok(material) => material,
            Err(e) => {
                eprintln!("승인 페이지: 실행 {} 의 검토 자료를 만들지 못했습니다: {e}", run.id);
                (None, Vec::new())
            }
        };
        match review {
            Some(Ok(Some(review))) => {
                if !review.files.is_empty() {
                    out.push("<h2>검토할 파일</h2>\n<ul>".into());
                    for file in &review.files {
                        let mark = if file.named { " · 승인 설명에 나온 파일" } else { "" };
                        out.push(format!("<li><code>{}</code>{mark}</li>", clean(&file.path)));
                    }
                    out.push("</ul>".into());
                }
                if let Some(rework) = &review.rework {
                    out.push(format!("<h2>반려한 뒤 바뀐 내용</h2>\n<pre>{}</pre>", clean(&rework.diff)));
                    if rework.truncated {
                        out.push("<p>바뀐 내용이 길어 앞부분만 보였습니다.</p>".into());
                    }
                }
            }
            Some(Err(e)) => eprintln!("승인 페이지: 실행 {} 의 검토 자료를 만들지 못했습니다: {e:#}", run.id),
            _ => {}
        }
        for (preview, source) in sources {
            out.push(format!("<h2>시안: {}</h2>", clean(&preview.title)));
            out.push(format!(
                "<p><code>{}</code> · 그린 화면은 이 PC 의 Studio 에서만 볼 수 있습니다. 여기서는 원본 글만 보여 줍니다.</p>",
                clean(&preview.path)
            ));
            match source {
                Ok((text, truncated)) => {
                    out.push(format!("<pre>{}</pre>", clean(&text)));
                    if truncated {
                        out.push(format!("<p>파일이 길어 앞 {} KB 만 보였습니다.</p>", CONTENT_LIMIT / 1024));
                    }
                }
                Err(why) => out.push(format!("<p>{}</p>", escape(why))),
            }
        }

        let seq = pending_request(&events).map(|(_, seq)| seq).unwrap_or_default();
        let step = format!(
            r#"<input type="hidden" name="step_id" value="{}">
<input type="hidden" name="seq" value="{seq}">"#,
            escape(&step_id)
        );
        if acting {
            out.push("<h2>답하기</h2>".into());
            out.push(format!(
                "<form method=\"post\" action=\"/approve/{id}\">\n{csrf}\n{step}\n<button type=\"submit\" name=\"decision\" value=\"approve\">승인</button>\n</form>"
            ));
            out.push(format!(
                "<form method=\"post\" action=\"/approve/{id}\">\n{csrf}\n{step}\n<label>반려 사유(2,000자까지. 재작업 단계의 에이전트에게 전합니다)\
<textarea name=\"reason\" maxlength=\"{REASON_LIMIT}\" rows=\"4\"></textarea></label>\n\
<button type=\"submit\" name=\"decision\" value=\"reject\" class=\"secondary\">반려</button>\n</form>"
            ));
        }
    } else if let Some(reason) = rejected_end(run) {
        let reason = reason.map(|r| clean(&r)).unwrap_or_else(|| "(사유 없음)".into());
        out.push(format!("<h2>반려로 끝났습니다</h2>\n<pre>{reason}</pre>"));
        if acting {
            out.push(format!(
                "<form method=\"post\" action=\"/approve/{id}/rework\">\n{csrf}\n<p>누르면 반려 사유를 재작업 단계의 에이전트에게 전하고 그 단계부터 다시 합니다.</p>\n\
<button type=\"submit\">반려 사유를 반영해 다시 시키기</button>\n</form>"
            ));
        }
    } else {
        out.push(format!("<p>지금은 승인을 기다리고 있지 않습니다. 지금 상태: {}. 페이지를 새로 열면 상태를 다시 봅니다.</p>", status_label(status)));
    }

    let recent = recent_lines(&events);
    if !recent.is_empty() {
        out.push(format!("<h2>최근 기록</h2>\n<pre>{}</pre>", clean(&recent.join("\n"))));
    }
    out.join("\n")
}

/// 기록 요약(`summary::lines`)의 마지막 줄들. 요약은 한 번에 앞에서부터 끊어 주므로 끝까지 이어 읽는다.
fn recent_lines(events: &[RunEvent]) -> Vec<String> {
    let last = events.last().map(|e| e.seq).unwrap_or(0);
    let mut recent = std::collections::VecDeque::new();
    let mut after = 0;
    loop {
        let (lines, next) = summary::lines(events, after);
        for line in lines {
            if recent.len() == RECENT_LINES {
                recent.pop_front();
            }
            recent.push_back(line);
        }
        if next >= last || next == after {
            return recent.into();
        }
        after = next;
    }
}
