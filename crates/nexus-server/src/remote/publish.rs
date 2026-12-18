//! 원격 올리기 페이지(`/publish/{id}`). 그 실행을 시작한 팀원이 바뀐 파일과 diff, 시크릿 경고를 확인하고 요청하면,
//! 하네스가 그 팀원을 작성자로 결과 브랜치(`nexus/<실행 id>`)에 커밋하고(`commit_reviewed`) 프로젝트의
//! `push_remote` 로 그 브랜치 하나만 올린다(`RepoLink::push_result`). PR 은 팀원이 직접 연다. 서버는 PR 을 만들거나
//! 병합하거나 강제로 올리지 않는다.
//!
//! 승인 페이지(`pages.rs`)와 같이 쿠키 세션과 CSRF 토큰만 받고, 화면에 넣는 값은 모두 경로를 지운 뒤 이스케이프한다.
//! 올릴 remote 는 요청마다 다시 읽은 `remote.toml` 의 그 프로젝트 `push_remote` 뿐이고 요청에서 받지 않는다.
//! push 가 실패하면 커밋은 남기고, 이유(주소와 이 PC 의 경로를 지운 것)와 "다시 올리기" 버튼을 보여 주며
//! 계정 감사 기록에 `push.failed` 로 적는다.
//!
//! 실행이 시작된 커밋까지의 기록에 그 remote 에 아직 없는 커밋(소유자가 올리지 않은 커밋)이 있으면, 결과 브랜치와
//! 함께 올라가므로 페이지는 그 수만 알리고 버튼을 두지 않으며, 두 POST 도 커밋·push 하기 전에 거절한다.
//! 결과 브랜치에서 올라갈 커밋 가운데 하네스가 이 실행에서 커밋하지 않은 것(실행 기록의 `repo.committed` 와
//! 실행 기록 폴더의 `harness-commits` 어디에도 없는 것, 예를 들어 소유자가 결과 브랜치에 손으로 병합한 커밋)이 있을 때도 같다.
//! 소유자가 작업 폴더에서 직접 커밋했으면 커밋할 때 `RepoLink::commit_as` 가 거절한다.

use std::sync::Arc;

use authgate::{escape, Session};
use axum::extract::rejection::FormRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use nexus_core::engine::Run;
use nexus_core::model::EventBody;
use nexus_core::repo::{Author, RepoLink};
use nexus_core::review::{open_p1, OpenP1};
use serde::Deserialize;

use super::pages::{bad_request, can_act, clean, csrf_failed, message, owned, owned_to_act, refused, status_label, Pages, READ_ONLY_NOTICE};
use super::read::{cut, hide_source, is_simulated, last_push, push_remote_of, CONTENT_LIMIT};
use super::{account_actor, scrub, summary};
use crate::{commit_reviewed, run_busy};

/// 계정 감사 기록에 싣는 실패 이유의 최대 글자 수
const AUDIT_REASON: usize = 1_000;
const TITLE: &str = "결과 올리기";

#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct PublishForm {
    csrf: String,
    /// 팀원이 본 변경의 식별자(`changes.tree`). 그 뒤에 작업 폴더가 바뀌었으면 커밋하지 않는다.
    tree: String,
    message: String,
    secrets_reviewed: bool,
    /// 해결되지 않은 리뷰 P1 지적을 확인하고 그대로 커밋하기로 했는지. P1 이 남았으면 없이는 커밋하지 않는다.
    p1_reviewed: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct PushForm {
    csrf: String,
}

fn path_of(run: &Run) -> String {
    format!("/publish/{}", run.id)
}

/// 하네스가 이 실행에서 만든 커밋(실행 기록의 `repo.committed`). `RepoLink` 가 `harness-commits` 와 합쳐 쓴다.
/// 커밋 작성자나 메시지로 가리지 않는다.
fn own_commits(run: &Run) -> Vec<String> {
    nexus_core::repo::harness_commits(&run.events())
}

/// 시작한 커밋까지의 기록이 remote 에 다 있고(`RepoLink::check_base_pushed`), 결과 브랜치에서 올라갈 커밋이 모두
/// 하네스가 이 실행에서 만든 것인지(`RepoLink::check_harness_commits`) 확인한다. 아니면 409 페이지.
async fn base_pushed(pages: &Pages, run: &Run, link: &RepoLink, remote: &str) -> Result<(), Response> {
    let checked = {
        let (link, remote, own) = (link.clone(), remote.to_string(), own_commits(run));
        tokio::task::spawn_blocking(move || link.check_base_pushed(&remote).and_then(|()| link.check_harness_commits(&remote, &own))).await
    };
    let text = match checked {
        Ok(Ok(())) => return Ok(()),
        Ok(Err(e)) => hide_source(scrub(&pages.state, format!("{e:#}")), run),
        Err(e) => {
            eprintln!("올리기 페이지: 실행 {} 의 시작 커밋을 확인하지 못했습니다: {e}", run.id);
            "시작한 커밋을 확인하지 못했습니다. 이 PC 의 운영자에게 알려 주세요.".to_string()
        }
    };
    Err(message(&pages.gate, StatusCode::CONFLICT, "올릴 수 없습니다", &text))
}

/// 올릴 수 있는 실행이면 (저장소 연결, remote 이름). 저장소를 연결하지 않았거나 프로젝트에 `push_remote` 가 없으면 403 페이지.
fn target(pages: &Pages, run: &Run) -> Result<(RepoLink, String), Response> {
    let gate = &pages.gate;
    let Some(link) = run.repo().cloned() else {
        let text = "저장소를 연결한 실행이 아닙니다. 올릴 결과 브랜치가 없습니다.";
        return Err(message(gate, StatusCode::FORBIDDEN, "올릴 수 없습니다", text));
    };
    let Some(remote) = push_remote_of(&pages.state, run) else {
        let text = "이 실행의 프로젝트에는 결과를 올릴 원격 저장소(remote.toml 의 push_remote)가 정해져 있지 않아 올릴 수 없습니다.";
        return Err(message(gate, StatusCode::FORBIDDEN, "올릴 수 없습니다", text));
    };
    Ok((link, remote))
}

pub(super) async fn page(State(pages): State<Pages>, Path(id): Path<String>, session: Session) -> Response {
    let run = match owned(&pages, &id, &session) {
        Ok(run) => run,
        Err(response) => return response,
    };
    let body = render(&pages, &run, &session, None).await;
    pages.gate.page(TITLE, &body)
}

/// "커밋하고 올리기": 본 변경을 그 팀원을 작성자로 커밋하고, 이어서 올린다.
pub(super) async fn publish(
    State(pages): State<Pages>,
    Path(id): Path<String>,
    session: Session,
    form: Result<Form<PublishForm>, FormRejection>,
) -> Response {
    let Ok(Form(form)) = form else { return bad_request(&pages.gate) };
    if !session.check_csrf(&form.csrf) {
        return csrf_failed(&pages.gate);
    }
    let run = match owned_to_act(&pages, &id, &session) {
        Ok(run) => run,
        Err(response) => return response,
    };
    let (link, remote) = match target(&pages, &run) {
        Ok(target) => target,
        Err(response) => return response,
    };
    // 리뷰 게이트의 P1 이 남은 변경은 사람의 확인 표시 없이 커밋하지 않는다(Studio 의 변경 탭과 같은 규칙).
    // 확인 표시는 같은 폼의 `tree` 에 묶인다: 그 뒤에 작업 폴더가 바뀌면 커밋이 거절된다.
    if !open_p1(&run.events()).is_empty() && !form.p1_reviewed {
        let text = "리뷰의 P1 지적이 해결되지 않은 채 남았습니다. 페이지에서 지적을 확인했다고 표시한 뒤 커밋하세요.";
        return message(&pages.gate, StatusCode::CONFLICT, "커밋할 수 없습니다", text);
    }
    // 소유자가 올리지 않은 커밋이 함께 올라가게 되면 커밋하기 전에 거절한다.
    if let Err(response) = base_pushed(&pages, &run, &link, &remote).await {
        return response;
    }
    let author = Author { name: session.account.name.clone(), email: session.account.email.clone() };
    let by = Some((author, account_actor(&session.account)));
    if let Err(e) = commit_reviewed(&pages.state, &run, form.message, form.tree, form.secrets_reviewed, by).await {
        return refused(&pages, &run, e);
    }
    push_and_show(&pages, &run, &session, link, remote).await
}

/// "다시 올리기": 앞서 올리지 못한 결과 브랜치를 다시 올린다. 새로 커밋하지 않는다.
pub(super) async fn push(
    State(pages): State<Pages>,
    Path(id): Path<String>,
    session: Session,
    form: Result<Form<PushForm>, FormRejection>,
) -> Response {
    let Ok(Form(form)) = form else { return bad_request(&pages.gate) };
    if !session.check_csrf(&form.csrf) {
        return csrf_failed(&pages.gate);
    }
    let run = match owned_to_act(&pages, &id, &session) {
        Ok(run) => run,
        Err(response) => return response,
    };
    let (link, remote) = match target(&pages, &run) {
        Ok(target) => target,
        Err(response) => return response,
    };
    if run_busy(&pages.state, &run) {
        let text = "에이전트가 아직 작업 중입니다. 끝난 뒤에 올리세요.";
        return message(&pages.gate, StatusCode::CONFLICT, "지금은 올릴 수 없습니다", text);
    }
    if let Err(response) = base_pushed(&pages, &run, &link, &remote).await {
        return response;
    }
    // 올릴 것이 없으면 push 하지 않는다(실패로 기록하지도 않는다).
    let pending = {
        let (link, remote) = (link.clone(), remote.clone());
        tokio::task::spawn_blocking(move || link.unpushed(&remote)).await
    };
    match pending {
        Ok(Ok(true)) => {}
        Ok(Ok(false)) => {
            let text = "올릴 커밋이 없습니다. 결과 브랜치를 이미 올렸거나 아직 커밋하지 않았습니다. 페이지를 새로 열어 지금 상태를 확인하세요.";
            return message(&pages.gate, StatusCode::CONFLICT, "올릴 것이 없습니다", text);
        }
        Ok(Err(e)) => {
            eprintln!("올리기 페이지: 실행 {} 의 올린 상태를 읽지 못했습니다: {e:#}", run.id);
            let text = "올린 상태를 확인하지 못했습니다. 이 PC 의 운영자에게 알려 주세요.";
            return message(&pages.gate, StatusCode::INTERNAL_SERVER_ERROR, "올릴 수 없습니다", text);
        }
        Err(e) => {
            eprintln!("올리기 페이지: 실행 {} 의 올린 상태를 읽지 못했습니다: {e}", run.id);
            let text = "올린 상태를 확인하지 못했습니다. 이 PC 의 운영자에게 알려 주세요.";
            return message(&pages.gate, StatusCode::INTERNAL_SERVER_ERROR, "올릴 수 없습니다", text);
        }
    }
    push_and_show(&pages, &run, &session, link, remote).await
}

/// 결과 브랜치를 올린다. 되면 `repo.pushed` 를 남기고 페이지로 돌아가고, 안 되면 이유와 "다시 올리기"를 보여 준다.
async fn push_and_show(pages: &Pages, run: &Arc<Run>, session: &Session, link: RepoLink, remote: String) -> Response {
    // 방금 남긴 커밋 기록(`repo.committed`)까지 읽는다.
    let own = own_commits(run);
    let pushed = tokio::task::spawn_blocking(move || link.push_result(&remote, &own)).await;
    let reason = match pushed {
        Ok(Ok(pushed)) => {
            run.emit(EventBody::RepoPushed {
                remote: pushed.remote,
                branch: pushed.branch,
                commit: pushed.commit,
                by: Some(account_actor(&session.account)),
            });
            return Redirect::to(&path_of(run)).into_response();
        }
        Ok(Err(e)) => format!("{e:#}"),
        Err(e) => {
            eprintln!("올리기 페이지: 실행 {} 을(를) 올리는 작업이 끝나지 못했습니다: {e}", run.id);
            "올리는 작업이 끝나지 못했습니다. 이 PC 의 운영자에게 알려 주세요.".to_string()
        }
    };
    // `push_result` 가 remote 주소와 자격 증명을 이미 지웠다. 섞여 든 이 PC 의 경로도 지운 뒤 기록하고 보여 준다.
    let reason = hide_source(scrub(&pages.state, reason), run);
    let detail: String = format!("{}: {reason}", run.id).chars().take(AUDIT_REASON).collect();
    pages.gate.audit("push.failed", Some(&session.account.id), Some(&detail));
    let body = render(pages, run, session, Some(&reason)).await;
    let mut response = pages.gate.page(TITLE, &body);
    *response.status_mut() = StatusCode::BAD_GATEWAY;
    response
}

/// 페이지 본문: 실행과 결과 브랜치, 올린 상태, 바뀐 파일과 diff, 시크릿 경고, 커밋 폼.
/// 올릴 수 없는 실행(저장소 없음, `push_remote` 없음)과 에이전트가 일하는 중인 실행에는 버튼을 두지 않는다.
async fn render(pages: &Pages, run: &Arc<Run>, session: &Session, failure: Option<&str>) -> String {
    let state = &pages.state;
    let clean = |text: &str| clean(state, run, text);
    let id = escape(&run.id);
    let csrf = format!(r#"<input type="hidden" name="csrf" value="{}">"#, escape(&session.csrf));
    let status = summary::status(state, run);

    let mut out = Vec::new();
    if is_simulated(run) {
        out.push(
            "<p class=\"unverified\">시뮬레이션 에이전트: 정해진 대본으로 도는 실행입니다. 아래 변경은 실제 AI 엔진의 결과가 아닙니다.</p>"
                .to_string(),
        );
    }
    let Some(link) = run.repo().cloned() else {
        out.push(format!("<dl><dt>실행</dt><dd><code>{id}</code></dd><dt>상태</dt><dd>{}</dd></dl>", status_label(status)));
        out.push("<p>저장소를 연결한 실행이 아닙니다. 빈 작업 폴더에서 시작한 실행은 올릴 결과 브랜치가 없습니다.</p>".into());
        return out.join("\n");
    };
    out.push(format!(
        "<dl><dt>실행</dt><dd><code>{id}</code></dd><dt>상태</dt><dd>{}</dd><dt>결과 브랜치</dt><dd><code>{}</code></dd></dl>",
        status_label(status),
        clean(&link.branch)
    ));
    if let Some(reason) = failure {
        out.push(format!(
            "<div class=\"error\"><p>결과 브랜치를 올리지 못했습니다. 커밋은 결과 브랜치에 남아 있습니다.</p>\n<pre>{}</pre></div>",
            clean(reason)
        ));
    }
    let remote = push_remote_of(state, run);
    if remote.is_none() {
        out.push(
            "<p>이 실행의 프로젝트에는 결과를 올릴 원격 저장소(remote.toml 의 push_remote)가 정해져 있지 않아 이 페이지에서 올릴 수 없습니다. \
이 PC 의 운영자에게 문의하세요.</p>"
                .into(),
        );
    }
    let busy = run_busy(state, run);
    if busy {
        out.push(format!(
            "<p>에이전트가 일하는 중이라 지금은 커밋하거나 올릴 수 없습니다. 지금 상태: {}. 끝난 뒤에 페이지를 새로 여세요.</p>",
            status_label(status)
        ));
    }
    let acting = can_act(session);
    if !acting {
        out.push(READ_ONLY_NOTICE.to_string());
    }
    let mut can_act = remote.is_some() && !busy && acting;

    // 변경, 올리지 않은 커밋, 비교 주소는 git 을 부르므로 블로킹 작업으로 만든다.
    let gathered = {
        let workspace = run.workspace();
        let remote = remote.clone();
        let own = own_commits(run);
        tokio::task::spawn_blocking(move || {
            let changes = link.changes(&workspace);
            let unpushed = remote.as_deref().map(|remote| link.unpushed(remote));
            let compare = remote.as_deref().and_then(|remote| link.compare_url_for(remote));
            let base = remote.as_deref().map(|remote| link.base_unpushed(remote));
            let foreign = remote.as_deref().map(|remote| link.foreign_unpushed(remote, &own));
            (changes, unpushed, compare, base, foreign)
        })
        .await
    };
    let (changes, unpushed, compare, base, foreign) = match gathered {
        Ok(gathered) => gathered,
        Err(e) => {
            eprintln!("올리기 페이지: 실행 {} 의 변경 내역을 읽지 못했습니다: {e}", run.id);
            out.push("<p>변경 내역을 읽지 못했습니다. 이 PC 의 운영자에게 알려 주세요.</p>".into());
            return out.join("\n");
        }
    };

    // 시작한 커밋까지의 기록에 remote 에 없는 커밋이 있으면 수만 알리고 버튼을 두지 않는다(소유자의 커밋 제목은 보이지 않는다).
    match base {
        Some(Ok(0)) | None => {}
        Some(Ok(count)) => {
            can_act = false;
            out.push(format!(
                "<div class=\"error\"><p>이 실행이 시작된 커밋에 원격 저장소 <code>{}</code> 에 아직 없는 커밋이 {count}개 있습니다. \
결과 브랜치와 함께 올라가게 되므로 이 페이지에서 커밋하거나 올릴 수 없습니다. 이 PC 의 운영자에게 원본 저장소를 먼저 push(또는 fetch)해 달라고 하세요.</p></div>",
                clean(remote.as_deref().unwrap_or_default())
            ));
        }
        Some(Err(e)) => {
            can_act = false;
            eprintln!("올리기 페이지: 실행 {} 의 시작 커밋을 확인하지 못했습니다: {e:#}", run.id);
            out.push("<p>시작한 커밋을 확인하지 못해 지금은 올릴 수 없습니다. 이 PC 의 운영자에게 알려 주세요.</p>".into());
        }
    }

    // 결과 브랜치에 하네스가 이 실행에서 커밋하지 않은 커밋이 있으면 수만 알리고 버튼을 두지 않는다(그 커밋의 내용은 보이지 않는다).
    match foreign {
        Some(Ok(0)) | None => {}
        Some(Ok(count)) => {
            can_act = false;
            out.push(format!(
                "<div class=\"error\"><p>결과 브랜치에 원격 저장소 <code>{}</code> 에 없는 커밋 가운데 하네스가 이 실행에서 커밋하지 않은 것이 {count}개 있습니다. \
함께 올라가게 되므로 이 페이지에서 커밋하거나 올릴 수 없습니다. 이 PC 의 운영자에게 결과 브랜치를 이 실행의 커밋으로 되돌려 달라고 하거나, \
운영자가 직접 확인하고 올려 달라고 하세요.</p></div>",
                clean(remote.as_deref().unwrap_or_default())
            ));
        }
        Some(Err(e)) => {
            can_act = false;
            eprintln!("올리기 페이지: 실행 {} 의 결과 브랜치 커밋을 확인하지 못했습니다: {e:#}", run.id);
            out.push("<p>결과 브랜치의 커밋을 확인하지 못해 지금은 올릴 수 없습니다. 이 PC 의 운영자에게 알려 주세요.</p>".into());
        }
    }

    match unpushed {
        Some(Ok(true)) => {
            out.push("<h2>올리지 않은 커밋</h2>\n<p>결과 브랜치에 아직 원격 저장소로 올리지 않은 커밋이 있습니다.</p>".into());
            if can_act {
                out.push(format!(
                    "<form method=\"post\" action=\"/publish/{id}/push\">\n{csrf}\n<button type=\"submit\">다시 올리기</button>\n</form>"
                ));
            }
        }
        Some(Ok(false)) => {
            if let Some((_, branch)) = last_push(run) {
                out.push(format!(
                    "<h2>올렸습니다</h2>\n<p>결과 브랜치 <code>{}</code> 를 원격 저장소로 올렸습니다. PR 은 직접 여세요.</p>",
                    clean(&branch)
                ));
                if let Some(url) = compare {
                    let url = escape(&url);
                    out.push(format!("<p>PR 을 열 비교 페이지: <a href=\"{url}\">{url}</a></p>"));
                }
            }
        }
        Some(Err(e)) => eprintln!("올리기 페이지: 실행 {} 의 올린 상태를 읽지 못했습니다: {e:#}", run.id),
        None => {}
    }

    let changes = match changes {
        Ok(changes) => changes,
        Err(e) => {
            eprintln!("올리기 페이지: 실행 {} 의 변경 내역을 읽지 못했습니다: {e:#}", run.id);
            out.push("<p>변경 내역을 읽지 못했습니다. 이 PC 의 운영자에게 알려 주세요.</p>".into());
            return out.join("\n");
        }
    };
    if changes.files.is_empty() {
        out.push("<p>커밋하지 않은 변경이 없습니다.</p>".into());
        return out.join("\n");
    }
    out.push(format!("<h2>바뀐 파일 {}개</h2>\n<ul>", changes.files.len()));
    for file in &changes.files {
        out.push(format!("<li><code>{} {}</code></li>", escape(&file.status), clean(&file.path)));
    }
    out.push("</ul>".into());
    if changes.secrets_total > 0 {
        out.push(format!(
            "<div class=\"error\"><p>새로 들어온 줄에 시크릿으로 보이는 곳이 {}곳 있습니다(자리만 보입니다). 커밋하기 전에 확인하세요.</p>\n<ul>",
            changes.secrets_total
        ));
        for secret in &changes.secrets {
            out.push(format!("<li><code>{}:{}</code> {}</li>", clean(&secret.path), secret.line, escape(&secret.kind)));
        }
        out.push("</ul></div>".into());
    }
    let open = open_p1(&run.events());
    if !open.is_empty() {
        out.push(p1_section(state, run, &open));
    }
    let mut diff = changes.diff;
    let truncated = cut(&mut diff, CONTENT_LIMIT) || changes.truncated;
    out.push(format!("<h2>바뀐 내용</h2>\n<pre>{}</pre>", clean(&diff)));
    if truncated {
        out.push("<p>바뀐 내용이 길어 앞부분만 보였습니다. 커밋은 바뀐 파일 전부를 담습니다.</p>".into());
    }

    if can_act {
        let tree = format!(r#"<input type="hidden" name="tree" value="{}">"#, escape(&changes.tree));
        let secrets = if changes.secrets_total > 0 {
            "<label><input type=\"checkbox\" name=\"secrets_reviewed\" value=\"true\"> 시크릿 경고를 확인했습니다. 시크릿이 아니어서 커밋해도 됩니다.</label>\n"
        } else {
            ""
        };
        let p1 = if open.is_empty() {
            ""
        } else {
            "<label><input type=\"checkbox\" name=\"p1_reviewed\" value=\"true\" required> 리뷰의 P1 지적을 확인했고, 이 상태로 커밋합니다.</label>\n"
        };
        out.push("<h2>커밋하고 올리기</h2>".into());
        out.push(format!(
            "<p>누르면 위의 변경을 작성자 {}(으)로 결과 브랜치에 커밋하고 원격 저장소로 올립니다. 그 사이 작업 폴더가 바뀌었으면 커밋하지 않습니다. \
PR 은 올린 뒤 직접 여세요.</p>",
            escape(&session.account.name)
        ));
        out.push(format!(
            "<form method=\"post\" action=\"/publish/{id}\">\n{csrf}\n{tree}\n<label>커밋 메시지<textarea name=\"message\" rows=\"3\" required></textarea></label>\n\
{secrets}{p1}<button type=\"submit\">커밋하고 올리기</button>\n</form>"
        ));
    }
    out.join("\n")
}

/// 해결되지 않은 리뷰 P1 지적. 리뷰어 에이전트가 쓴 글이므로 경로를 지우고 이스케이프하며, 하네스의 판정이 아니라고 밝힌다.
fn p1_section(state: &crate::Shared, run: &Run, open: &[OpenP1]) -> String {
    let mut out = vec![
        "<div class=\"error\"><p>리뷰 게이트의 P1 지적이 해결되지 않은 채 남았습니다. 아래는 리뷰어 에이전트의 지적입니다(에이전트의 말이며 하네스가 판정한 것이 아닙니다). \
확인했다고 표시해야 커밋할 수 있습니다.</p>"
            .to_string(),
    ];
    for review in open {
        out.push(format!(
            "<p><code>{}</code> · 리뷰어 {} · P1 {}건</p>\n<ul>",
            clean(state, run, &review.step_id),
            clean(state, run, &review.role),
            review.blocking
        ));
        for finding in &review.findings {
            let place = match (&finding.path, finding.line) {
                (Some(path), Some(line)) => format!(" <code>{}:{line}</code>", clean(state, run, path)),
                (Some(path), None) => format!(" <code>{}</code>", clean(state, run, path)),
                _ => String::new(),
            };
            out.push(format!("<li>{:?}{place} {}</li>", finding.priority, clean(state, run, &finding.message)));
        }
        out.push("</ul>".into());
    }
    out.push("</div>".into());
    out.join("\n")
}
