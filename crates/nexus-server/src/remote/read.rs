//! 원격 읽기 도구의 본문. 결과는 AI 클라이언트가 읽는 짧은 글이다(한 줄에 한 항목).
//! 이 PC 의 경로(프로젝트 원본, 작업 폴더, 데이터 폴더)는 결과와 오류에 넣지 않는다. 읽기 실패의 자세한 이유는
//! 서버 출력에만 남긴다.

use std::collections::HashSet;
use std::io::Read as _;
use std::sync::Arc;

use authgate::Identity;
use nexus_core::config::HarnessConfig;
use nexus_core::engine::Run;
use nexus_core::engines::{is_available, load_engines};
use nexus_core::guardrails;
use nexus_core::history;
use nexus_core::repo;
use nexus_core::snapshot::{RunKind, RunSnapshot};
use nexus_core::sop::load_sops;

use super::summary;
use super::{public_url, remote_run, wait_for_change};
use crate::{run_busy, Shared, HISTORY_LIMIT};

/// `read_file`, `get_changes` 가 한 번에 주는 최대 바이트
pub(crate) const CONTENT_LIMIT: usize = 256 * 1024;
/// `list_files` 가 한 번에 주는 최대 파일 수
const FILE_LINES: usize = 1000;

type Reply = Result<String, String>;

/// 원격으로 시작한 실행. 로컬에서 시작한 실행은 없는 것과 같다.
fn find(state: &Shared, id: &str) -> Result<Arc<Run>, String> {
    remote_run(state, id).map(|(run, _)| run).map_err(|e| e.text())
}

/// 실행이 시작할 때 고정한 하네스(저장소를 연결했으면 `.git` 보호를 더한 것). 읽을 수 없으면 파일을 읽지 않는다.
pub(crate) fn harness_of(run: &Run) -> Result<HarnessConfig, String> {
    let snapshot = RunSnapshot::load(run.dir()).map_err(|e| {
        eprintln!("원격 읽기: 실행 {} 의 설정 스냅샷을 읽지 못했습니다: {e:#}", run.id);
        "이 실행의 하네스 설정을 읽을 수 없어 파일을 보여 줄 수 없습니다".to_string()
    })?;
    let mut config = snapshot.settings.harness;
    if run.repo().is_some() {
        repo::harden(&mut config);
    }
    Ok(config)
}

/// 서버 쪽 실패. 자세한 이유(경로가 들어 있을 수 있다)는 서버 출력에만 남긴다.
fn failed(what: &str, e: impl std::fmt::Display) -> String {
    eprintln!("원격 읽기: {what}: {e}");
    format!("{what}. 이 PC 의 운영자에게 알려 주세요.")
}

/// 사람이 준 값(경로)을 결과에 다시 보여 줄 때: 한 줄, 200자까지
fn shown(text: &str) -> String {
    let flat: String = text.chars().filter(|c| !c.is_control()).take(200).collect();
    flat
}

fn first_line(text: &str, max: usize) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if line.chars().count() <= max {
        line.to_string()
    } else {
        format!("{}…", line.chars().take(max).collect::<String>())
    }
}

/// 바이트 한도에서 글자 경계에 맞춰 자른다. 잘랐으면 true.
pub(crate) fn cut(text: &mut String, limit: usize) -> bool {
    if text.len() <= limit {
        return false;
    }
    let mut at = limit;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    text.truncate(at);
    true
}

pub(crate) fn list_sops(state: &Shared) -> Reply {
    let sops = load_sops(&state.cfg.root).map_err(|e| failed("SOP 목록을 읽지 못했습니다", format!("{e:#}")))?;
    let mut out = vec!["SOP 목록(start_sop 의 sop_id). 단계 옆의 [뺄 수 있음] 은 skip_steps 로 뺄 수 있는 단계다.".to_string()];
    // 대화형 개발용 SOP 는 start_chat 이 쓴다. start_sop 으로 시작할 수 없으므로 목록에 넣지 않는다.
    for sop in sops.iter().filter(|sop| !sop.interactive) {
        out.push(format!("{} · {}: {}", sop.id, first_line(&sop.name, 100), first_line(&sop.description, 300)));
        let steps: Vec<String> = sop
            .steps
            .iter()
            .map(|step| format!("{}({}){}", step.id, first_line(&step.title, 80), if step.optional { "[뺄 수 있음]" } else { "" }))
            .collect();
        out.push(format!("  단계: {}", steps.join(", ")));
    }
    Ok(out.join("\n"))
}

pub(crate) fn list_engines(state: &Shared) -> Reply {
    let engines = load_engines(&state.cfg.root).map_err(|e| failed("엔진 목록을 읽지 못했습니다", format!("{e:#}")))?;
    let mut out = vec![
        "engine 을 주지 않으면 시뮬레이션 에이전트(정해진 대본)로 돈다. 실제 AI 결과가 아니다.".to_string(),
        "쓸 수 있는 엔진(engine id · 이름 · model id):".to_string(),
    ];
    let usable: Vec<_> = engines.iter().filter(|e| is_available(e)).collect();
    if usable.is_empty() {
        out.push("(이 PC 에서 쓸 수 있는 엔진이 없습니다)".into());
    }
    for engine in usable {
        let models: Vec<String> = engine.model_choices().iter().map(|m| format!("{}({})", m.id, first_line(&m.name, 60))).collect();
        let models = if models.is_empty() { "CLI 기본 모델".to_string() } else { models.join(", ") };
        out.push(format!("{} · {} · 모델: {models}", engine.id, first_line(&engine.name, 60)));
    }
    Ok(out.join("\n"))
}

pub(crate) fn list_projects(state: &Shared) -> Reply {
    // 요청마다 다시 읽는다. 경로, 프리셋, push 할 remote 는 주지 않는다.
    let projects = nexus_core::remote::projects(&state.cfg.root)
        .map_err(|e| failed("remote.toml 의 프로젝트 목록에 오류가 있습니다", format!("{e:#}")))?;
    if projects.is_empty() {
        return Ok("등록된 프로젝트가 없습니다. project 없이 시작하면 빈 작업 폴더에서 시작한다.".into());
    }
    let mut out = vec![format!("프로젝트 {}개(project id · 이름):", projects.len())];
    out.extend(projects.iter().map(|p| format!("{} · {}", p.id, first_line(&p.name, 100))));
    Ok(out.join("\n"))
}

pub(crate) async fn list_runs(state: &Shared, who: &Identity, all: bool) -> Reply {
    // viewer 는 언제나 전부, member 는 all 일 때만 전부
    let everyone = all || who.role != "member";
    let data = state.cfg.data.clone();
    let runs = tokio::task::spawn_blocking(move || history::list(&data, HISTORY_LIMIT))
        .await
        .map_err(|e| failed("실행 목록을 읽지 못했습니다", e))?;
    let mut out = Vec::new();
    // 지시가 하나도 없는 대화는 지난 실행 목록(history)에 없다. 서버가 들고 있는 대화에서 찾아 먼저 보여 준다.
    let listed: HashSet<&str> = runs.iter().map(|run| run.id.as_str()).collect();
    let fresh: Vec<Arc<Run>> =
        state.chats.lock().unwrap().values().filter(|chat| !listed.contains(chat.run.id.as_str())).map(|chat| chat.run.clone()).collect();
    for run in fresh {
        let Some(by) = RunSnapshot::load(run.dir()).ok().and_then(|snapshot| snapshot.requested_by) else { continue };
        if !everyone && by.account_id != who.account_id {
            continue;
        }
        let status = summary::status(state, &run);
        out.push(format!("{} · {status} · 대화 · (아직 지시 없음) · 요청: {}", run.id, first_line(&by.name, 60)));
    }
    for run in runs {
        let Some(by) = &run.requested_by else { continue };
        if !everyone && by.account_id != who.account_id {
            continue;
        }
        // 서버가 들고 있는 실행은 지금 상태를, 아니면 기록에 남은 상태를 쓴다(끝나지 못한 채 남은 실행은 멈춤).
        let live = state.runs.lock().unwrap().get(&run.id).cloned();
        let status = match live {
            Some(live) => summary::status(state, &live),
            None if run.status == "running" => {
                if run.kind == "sop" {
                    "stopped"
                } else {
                    "idle"
                }
            }
            None => run.status,
        };
        let kind = match &run.sop_id {
            Some(sop) => format!("SOP {sop}"),
            None => "대화".to_string(),
        };
        out.push(format!("{} · {status} · {kind} · {} · 요청: {}", run.id, first_line(&run.title, 90), first_line(&by.name, 60)));
    }
    let scope = if everyone { "원격으로 시작한 모든 실행" } else { "내가 시작한 실행" };
    if out.is_empty() {
        return Ok(format!("{scope}이 없습니다."));
    }
    out.insert(0, format!("{scope} {}개(최근 것부터, run_id · 상태 · 종류 · 제목 · 요청한 사람):", out.len()));
    Ok(out.join("\n"))
}

/// 상태가 바뀌거나 새 기록이 생기기를 `wait_seconds` 동안 기다린 뒤 `report` 를 돌려준다.
pub(crate) async fn get_run(state: &Shared, id: &str, after_seq: u64, wait_seconds: u64) -> Reply {
    let run = find(state, id)?;
    wait_for_change(state, id, after_seq, wait_seconds).await.map_err(|e| e.text())?;
    Ok(report(state, &run, after_seq))
}

/// 실행 도구(`start_*`, `send_message`, `stop_run`, `get_run`)가 함께 쓰는 결과: `키: 값` 줄(run_id, status,
/// simulated, approval_url, publish_url, next_seq)과 `after_seq` 뒤의 기록 요약.
/// 시뮬레이션 에이전트로 도는 실행이면 첫 줄에 그렇다고 적는다. 승인 주소는 승인을 기다릴 때만 준다.
pub(crate) fn report(state: &Shared, run: &Run, after_seq: u64) -> String {
    let status = summary::status(state, run);
    let simulated = is_simulated(run);
    let events = run.events();
    let (lines, next) = summary::lines(&events, after_seq);
    let last = events.last().map(|e| e.seq).unwrap_or(0);
    let mut out = Vec::new();
    if simulated {
        out.push("시뮬레이션 에이전트: 정해진 대본으로 도는 실행이다. 실제 AI 엔진의 결과가 아니다.".to_string());
    }
    out.push(format!("run_id: {}", run.id));
    out.push(format!("status: {status}"));
    if simulated {
        out.push("simulated: true".into());
    }
    if let (true, Some(url)) = (status == "waiting_approval", public_url(state)) {
        out.push(format!("approval_url: {url}/approve/{}", run.id));
        out.push("(승인과 반려는 사람이 브라우저에서 approval_url 을 열어 한다. 도구로는 할 수 없다)".into());
    }
    if let Some(url) = publish_url(state, run) {
        out.push(format!("publish_url: {url}"));
    }
    out.push(format!("next_seq: {next}"));
    if status == "running" {
        out.push(format!("(아직 일하는 중이다. get_run 을 after_seq = {next} 로 다시 불러 이어 본다)"));
    }
    if lines.is_empty() {
        out.push(format!("(after_seq {after_seq} 뒤의 새 기록이 없습니다)"));
    }
    out.extend(lines);
    if next < last {
        out.push(format!("(기록이 더 있습니다. after_seq = {next} 로 다시 부르세요)"));
    }
    hide_source(out.join("\n"), run)
}

/// 엔진 없이 시작한 SOP 실행(시뮬레이션 에이전트). 근거는 시작할 때 고정한 설정 스냅샷이다.
pub(crate) fn is_simulated(run: &Run) -> bool {
    RunSnapshot::load(run.dir()).is_ok_and(|snapshot| snapshot.settings.kind == RunKind::Sop && snapshot.settings.engine.is_none())
}

/// 실행이 연결한 저장소가 `remote.toml` 의 프로젝트이고 그 프로젝트에 `push_remote` 가 있으면 그 remote 이름.
/// 요청마다 `remote.toml` 을 다시 읽는다. remote 는 이 파일에서만 정하고 요청에서 받지 않는다.
pub(crate) fn push_remote_of(state: &Shared, run: &Run) -> Option<String> {
    let link = run.repo()?;
    let source = std::fs::canonicalize(&link.source).ok()?;
    let projects = nexus_core::remote::projects(&state.cfg.root).ok()?;
    projects
        .into_iter()
        .filter(|project| std::fs::canonicalize(&project.repo_path).is_ok_and(|path| path == source))
        .find_map(|project| project.push_remote)
}

/// 결과를 올릴 수 있는 프로젝트(`push_remote` 가 있는 것)의 저장소를 연결한 실행이면 올리기 페이지 주소.
fn publish_url(state: &Shared, run: &Run) -> Option<String> {
    let url = public_url(state)?;
    push_remote_of(state, run).map(|_| format!("{url}/publish/{}", run.id))
}

/// 이 실행에서 마지막으로 올린 결과(`repo.pushed`)의 (remote, 브랜치)
pub(crate) fn last_push(run: &Run) -> Option<(String, String)> {
    run.events().into_iter().rev().find_map(|event| match event.body {
        nexus_core::model::EventBody::RepoPushed { remote, branch, .. } => Some((remote, branch)),
        _ => None,
    })
}

pub(crate) async fn list_files(state: &Shared, id: &str) -> Reply {
    let run = find(state, id)?;
    let config = harness_of(&run)?;
    let listed = {
        let run = run.clone();
        tokio::task::spawn_blocking(move || {
            let workspace = run.workspace();
            run.files().map(|files| {
                files
                    .into_iter()
                    .filter_map(|path| {
                        let full = guardrails::resolve_within(&workspace, &path).ok()?;
                        let meta = std::fs::symlink_metadata(full).ok()?;
                        meta.is_file().then_some((path, meta.len()))
                    })
                    .collect::<Vec<_>>()
            })
        })
        .await
        .map_err(|e| failed("파일 목록을 읽지 못했습니다", e))?
        .map_err(|e| failed("파일 목록을 읽지 못했습니다", format!("{e:#}")))?
    };
    if listed.is_empty() {
        return Ok("작업 폴더에 파일이 없습니다.".into());
    }
    let mut out = vec![format!("작업 폴더의 파일 {}개(경로 · 크기):", listed.len())];
    let mut bytes = 0;
    for (shown_count, (path, size)) in listed.iter().enumerate() {
        let mark = if guardrails::check_path(&config, path).is_some() { " · 보호 경로(읽을 수 없음)" } else { "" };
        let line = format!("{path} · {size} B{mark}");
        if shown_count == FILE_LINES || bytes + line.len() > summary::MAX_BYTES {
            out.push(format!("(나머지 {}개는 생략)", listed.len() - shown_count));
            break;
        }
        bytes += line.len() + 1;
        out.push(line);
    }
    Ok(hide_source(out.join("\n"), &run))
}

pub(crate) async fn read_file(state: &Shared, id: &str, path: &str) -> Reply {
    let run = find(state, id)?;
    let config = harness_of(&run)?;
    // 경로를 확인하기 전에는 파일을 열지 않는다. 작업 폴더 밖, 링크를 거치는 경로, 이 실행의 보호 경로는 거절한다.
    let target = guardrails::resolve(&config, &run.workspace(), path)
        .map_err(|v| format!("읽을 수 없는 경로입니다: {}", v.detail))?;
    let read = tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, u64), String> {
        let file = std::fs::File::open(&target).map_err(|_| "파일이 없습니다".to_string())?;
        let meta = file.metadata().map_err(|_| "파일을 읽을 수 없습니다".to_string())?;
        if !meta.is_file() {
            return Err("파일이 아닙니다".into());
        }
        let mut bytes = Vec::new();
        file.take(CONTENT_LIMIT as u64).read_to_end(&mut bytes).map_err(|_| "파일을 읽을 수 없습니다".to_string())?;
        Ok((bytes, meta.len()))
    });
    let (bytes, size) = read.await.map_err(|e| failed("파일을 읽지 못했습니다", e))??;
    let truncated = size > bytes.len() as u64;
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        // 한도에서 자른 자리가 글자 중간이면 그 글자만 뺀다.
        Err(e) if truncated && e.utf8_error().error_len().is_none() => {
            let valid = e.utf8_error().valid_up_to();
            let mut bytes = e.into_bytes();
            bytes.truncate(valid);
            String::from_utf8(bytes).unwrap_or_default()
        }
        Err(_) => return Err(format!("{} 은(는) 글 파일(UTF-8)이 아니라 보여 줄 수 없습니다", shown(path))),
    };
    if text.contains('\0') {
        return Err(format!("{} 은(는) 글 파일이 아니라 보여 줄 수 없습니다", shown(path)));
    }
    let mut out = format!("파일: {} · {size} B\n----\n{text}", shown(path));
    if truncated {
        out.push_str(&format!("\n---- 잘림: 앞 {} KB 만 보였습니다(전체 {size} B)", CONTENT_LIMIT / 1024));
    }
    Ok(hide_source(out, &run))
}

pub(crate) async fn get_changes(state: &Shared, id: &str) -> Reply {
    let run = find(state, id)?;
    let Some(link) = run.repo().cloned() else {
        return Ok("이 실행은 저장소를 연결하지 않았습니다(빈 작업 폴더에서 시작). 변경 내역(diff)이 없으니 list_files 와 read_file 로 본다.".into());
    };
    let busy = run_busy(state, &run);
    let workspace = run.workspace();
    let pushed = last_push(&run);
    let (changes, compare) = {
        let link = link.clone();
        let remote = pushed.as_ref().map(|(remote, _)| remote.clone());
        tokio::task::spawn_blocking(move || (link.changes(&workspace), remote.and_then(|remote| link.compare_url_for(&remote))))
            .await
            .map_err(|e| failed("변경 내역을 읽지 못했습니다", e))?
    };
    let changes = changes.map_err(|e| failed("변경 내역을 읽지 못했습니다", format!("{e:#}")))?;
    let mut out = vec![format!("결과 브랜치: {}", link.branch)];
    if let Some(url) = publish_url(state, &run) {
        out.push(format!("publish_url: {url}"));
        out.push("(커밋하고 올리는 것은 사람이 브라우저에서 publish_url 을 열어 한다. 도구로는 할 수 없다)".into());
    }
    // 올린 뒤에는 브랜치 이름과, GitHub·GitLab 이면 PR 을 열 비교 페이지 주소(자격 증명 없음)를 준다. PR 은 사람이 연다.
    if let Some((_, branch)) = &pushed {
        out.push(format!("pushed_branch: {branch}"));
        if let Some(url) = compare {
            out.push(format!("compare_url: {url}"));
        }
    }
    out.extend([
        format!("에이전트가 일하는 중: {}", if busy { "예" } else { "아니오" }),
        format!("이 실행에서 이미 커밋한 것: {}", if changes.committed { "있음" } else { "없음" }),
        format!("커밋하지 않은 변경 파일 {}개(상태 · 경로):", changes.files.len()),
    ]);
    out.extend(changes.files.iter().map(|f| format!("{} {}", f.status, f.path)));
    if changes.secrets_total > 0 {
        out.push(format!("시크릿으로 보이는 곳 {}곳(값은 싣지 않음):", changes.secrets_total));
        out.extend(changes.secrets.iter().map(|s| format!("{}:{} {}", s.path, s.line, s.kind)));
    }
    let mut diff = changes.diff;
    let cut_here = cut(&mut diff, CONTENT_LIMIT);
    out.push("---- diff".into());
    out.push(diff);
    if cut_here || changes.truncated {
        out.push("---- 잘림: diff 의 앞부분만 보였습니다".into());
    }
    Ok(hide_source(out.join("\n"), &run))
}

/// 저장소를 연결한 실행이면 그 원본 경로를 글에서 지운다. 실행을 다루는 네 도구(`get_run`, `list_files`, `read_file`,
/// `get_changes`)가 모두 거친다. 원본이 `remote.toml` 에서 빠진 프로젝트여도 `scrub` 과 상관없이 지워진다.
pub(crate) fn hide_source(text: String, run: &Run) -> String {
    match run.repo() {
        Some(link) => super::hide_path(text, &link.source),
        None => text,
    }
}
