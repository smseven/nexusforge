//! 원격 도구가 돌려주는 실행 상태와 이벤트 요약. 이벤트 JSON 을 그대로 주지 않고 사람이 읽는 줄로 줄인다.
//!
//! 에이전트가 쓴 글(메시지, 명령, 승인 요약)은 믿을 수 없는 글이다. 한 줄로 펴고 길이를 자른다.
//! 파일 내용, 명령 출력, 자료·참조 문서 내용, 이 PC 의 경로(저장소 원본, 참조 문서 폴더)는 싣지 않는다.

use nexus_core::engine::Run;
use nexus_core::model::{EventBody, HookPhase, RunEvent, RunStatus};

use crate::Shared;

/// 한 번에 돌려주는 최대 줄 수와 바이트
pub(crate) const MAX_LINES: usize = 200;
pub(crate) const MAX_BYTES: usize = 64 * 1024;
/// 에이전트의 글 한 조각의 최대 글자 수
const TEXT_CHARS: usize = 500;
/// 명령·경로 같은 짧은 값의 최대 글자 수
const SHORT_CHARS: usize = 200;

/// 원격 도구가 보는 실행 상태: running, waiting_approval, idle(대화가 다음 지시를 기다림), completed, failed, stopped.
pub(crate) fn status(state: &Shared, run: &Run) -> &'static str {
    if let Some(chat) = state.chats.lock().unwrap().get(&run.id) {
        return if chat.is_busy() { "running" } else { "idle" };
    }
    match run.status() {
        RunStatus::Running if pending_approval(&run.events()).is_some() => "waiting_approval",
        RunStatus::Running => "running",
        RunStatus::Completed => "completed",
        RunStatus::Failed => "failed",
        RunStatus::Stopped => "stopped",
    }
}

/// 답을 기다리는 승인 요청의 단계 id. 요청 뒤에 답이나 실행의 끝·멈춤·재개가 오면 없다.
pub(crate) fn pending_approval(events: &[RunEvent]) -> Option<String> {
    let mut pending = None;
    for event in events {
        match &event.body {
            EventBody::ApprovalRequested { step_id, .. } => pending = Some(step_id.clone()),
            EventBody::ApprovalResolved { .. }
            | EventBody::RunCompleted {}
            | EventBody::RunFailed { .. }
            | EventBody::RunStopped { .. }
            | EventBody::RunResumed { .. }
            | EventBody::CheckpointRestored { .. } => pending = None,
            _ => {}
        }
    }
    pending
}

/// 믿을 수 없는 글을 한 줄로 펴고 `max` 글자에서 자른다.
fn one_line(text: &str, max: usize) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        format!("{}…", flat.chars().take(max).collect::<String>())
    }
}

fn first_line(text: &str, max: usize) -> String {
    one_line(text.lines().find(|l| !l.trim().is_empty()).unwrap_or(""), max)
}

/// 이벤트 하나를 한 줄로. 원격 클라이언트가 알 필요가 없는 이벤트는 None.
fn line(event: &RunEvent) -> Option<String> {
    let text = match &event.body {
        EventBody::RunStarted { goal, provider, requested_by, .. } => {
            let agent = if provider == "simulated" { "시뮬레이션 에이전트".to_string() } else { one_line(provider, SHORT_CHARS) };
            let by = requested_by.as_ref().map(|a| format!(" · 요청: {}", one_line(&a.name, SHORT_CHARS))).unwrap_or_default();
            format!("실행 시작: {} · 에이전트: {agent}{by}", first_line(goal, TEXT_CHARS))
        }
        EventBody::StepStarted { step_id, role, title } => {
            format!("단계 시작: {} ({step_id}, 역할 {role})", one_line(title, SHORT_CHARS))
        }
        EventBody::StepCompleted { step_id, .. } => format!("단계 끝: {step_id}"),
        EventBody::StepSkipped { step_id, detail, .. } => format!("단계 건너뜀: {step_id} · {}", one_line(detail, SHORT_CHARS)),
        EventBody::AgentMessage { role, text, .. } => format!("에이전트({role}): {}", one_line(text, TEXT_CHARS)),
        EventBody::ToolCommand { command, exit_code, .. } => {
            let verdict = match exit_code {
                Some(0) => "성공".to_string(),
                Some(code) => format!("실패(종료 코드 {code})"),
                None => "실패(종료 코드 없음)".to_string(),
            };
            format!("명령 {verdict}: $ {}", one_line(command, SHORT_CHARS))
        }
        EventBody::ToolWrite { path, bytes, .. } => format!("파일 씀: {} ({bytes} B)", one_line(path, SHORT_CHARS)),
        EventBody::GuardrailBlocked { rule, target, detail, .. } => {
            format!("가드레일 차단({rule}): {} · {}", one_line(target, SHORT_CHARS), one_line(detail, SHORT_CHARS))
        }
        EventBody::HookResult { phase, result, .. } => {
            let phase = match phase {
                HookPhase::PreExit => "최종 검증",
                HookPhase::PostEdit => "수정 후 검증",
            };
            let commands: Vec<String> = result
                .commands
                .iter()
                .map(|c| format!("{} {}", if c.exit_code == Some(0) { "✓" } else { "✗" }, one_line(&c.command, SHORT_CHARS)))
                .collect();
            let verdict = if result.passed { "통과" } else { "실패" };
            format!("검증 {verdict}({phase}): {} · 진단 {}건", commands.join(", "), result.diagnostics.len())
        }
        EventBody::SelfHealRetry { attempt, max, .. } => format!("자가 수정: 진단을 받아 다시 시도 {attempt}/{max}"),
        EventBody::CircuitOpen { attempts, .. } => format!("서킷 열림: {attempts}회 연속 실패"),
        EventBody::ApprovalRequested { step_id, summary, .. } => {
            format!("승인 요청: {step_id} · {} · 승인은 사람이 approval_url 에서 한다", one_line(summary, TEXT_CHARS))
        }
        EventBody::ApprovalResolved { step_id, approved, reason, by, .. } => {
            let who = by.as_ref().map(|a| format!(" · {}", one_line(&a.name, SHORT_CHARS))).unwrap_or_default();
            match (approved, reason) {
                (true, _) => format!("승인됨: {step_id}{who}"),
                (false, Some(reason)) => format!("반려됨: {step_id} · 사유: {}{who}", one_line(reason, TEXT_CHARS)),
                (false, None) => format!("반려됨: {step_id}{who}"),
            }
        }
        EventBody::ExitChecked { met, items, .. } => {
            let items: Vec<String> =
                items.iter().map(|i| format!("{} {}", if i.ok { "✓" } else { "✗" }, one_line(&i.label, SHORT_CHARS))).collect();
            format!("완료 조건 {}: {}", if *met { "충족" } else { "미충족" }, items.join(", "))
        }
        EventBody::RequirementsChecked { required, items, .. } => {
            let items: Vec<String> = items
                .iter()
                .map(|i| {
                    let verdict = serde_json::to_value(i.status).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
                    format!("{} {verdict}", one_line(&i.id, 20))
                })
                .collect();
            let required = if *required { "완료 조건에 포함" } else { "참고용" };
            format!("요구사항 판정({required}): {}", items.join(", "))
        }
        EventBody::ReviewChecked { findings, blocking, round, max_rounds, .. } => {
            format!("리뷰 {round}/{max_rounds}번째: P1 {blocking}건, 지적 모두 {}건", findings.len())
        }
        EventBody::ReworkStarted { step_id, round, .. } => format!("재작업 시작: {step_id}부터 ({round}번째)"),
        EventBody::ChatUser { text, by, .. } => {
            let who = by.as_ref().map(|a| one_line(&a.name, SHORT_CHARS)).unwrap_or_else(|| "로컬".into());
            format!("지시({who}): {}", one_line(text, TEXT_CHARS))
        }
        EventBody::TurnFailed { reason, .. } => format!("지시 실패: {}", one_line(reason, TEXT_CHARS)),
        EventBody::EngineCall { engine, ok: false, .. } => format!("엔진 호출 실패: {}", one_line(engine, SHORT_CHARS)),
        EventBody::RunCompleted {} => "실행 완료: 모든 단계를 마쳤다".to_string(),
        EventBody::RunFailed { reason } => format!("실행 실패: {}", one_line(reason, TEXT_CHARS)),
        EventBody::RunStopped { step_id, .. } => format!("실행 멈춤: {step_id}"),
        EventBody::RunResumed { step_id, .. } => format!("실행 재개: {step_id}부터"),
        EventBody::ChatContinued { .. } => "SOP 실행을 마치고 같은 작업 폴더에서 대화로 이어 간다".to_string(),
        EventBody::CheckpointRestored { step_id, hash, .. } => format!("체크포인트로 되돌림: {step_id} 시점 {hash}"),
        // 원본 저장소의 경로(`source`)는 이 PC 의 경로라 싣지 않는다.
        EventBody::RepoAttached { branch, .. } => format!("저장소 연결: 결과 브랜치 {branch}"),
        EventBody::RepoCommitted { branch, commit, files, .. } => {
            format!("커밋: {branch} {} · 파일 {files}개", commit.chars().take(12).collect::<String>())
        }
        EventBody::RepoPushed { remote, branch, .. } => format!("올림: {remote} {branch}"),
        _ => return None,
    };
    Some(format!("#{} {text}", event.seq))
}

/// `after_seq` 뒤의 이벤트를 요약한 줄과 다음에 이어 읽을 번호(`next_seq`).
/// 최대 200줄·64KB 다. 끊기면 `next_seq` 는 마지막으로 넣은 이벤트의 번호이고, 다 넣으면 마지막 이벤트의 번호다.
/// 다음에 `after_seq = next_seq` 로 부르면 그 뒤부터 이어진다.
pub(crate) fn lines(events: &[RunEvent], after_seq: u64) -> (Vec<String>, u64) {
    let mut out = Vec::new();
    let mut bytes = 0;
    let mut next = after_seq;
    for event in events.iter().filter(|e| e.seq > after_seq) {
        if let Some(line) = line(event) {
            if out.len() == MAX_LINES || bytes + line.len() + 1 > MAX_BYTES {
                break;
            }
            bytes += line.len() + 1;
            out.push(line);
        }
        next = event.seq;
    }
    (out, next)
}

#[cfg(test)]
mod tests {
    use nexus_core::model::{HookCommandResult, HookExecutionResult};

    use super::*;

    fn event(seq: u64, body: EventBody) -> RunEvent {
        RunEvent { seq, ts: seq, run_id: "0123456789ab".into(), body }
    }

    fn sample() -> Vec<RunEvent> {
        let hook = HookExecutionResult {
            step_id: "impl".into(),
            passed: false,
            duration_ms: 3,
            diagnostics: Vec::new(),
            exit_criteria_met: false,
            checkpoint_hash: String::new(),
            commands: vec![HookCommandResult { command: "npm test".into(), exit_code: Some(1), duration_ms: 3, timed_out: false }],
        };
        vec![
            event(1, EventBody::RunStarted {
                sop_id: "s".into(),
                goal: "목표 첫 줄\n둘째 줄".into(),
                provider: "simulated".into(),
                harness: "project".into(),
                attachments: Vec::new(),
                requested_by: None,
            }),
            event(2, EventBody::StepStarted { step_id: "impl".into(), role: "dev".into(), title: "구현".into() }),
            event(3, EventBody::SkillLoaded { step_id: "impl".into(), role: "dev".into(), skill: "x".into(), tokens: 1 }),
            event(4, EventBody::AgentMessage { step_id: "impl".into(), role: "dev".into(), text: "여러\n줄\n\n메시지".into() }),
            event(5, EventBody::ToolCommand {
                step_id: "impl".into(),
                role: "dev".into(),
                command: "npm test".into(),
                exit_code: Some(0),
                output: "출력 내용 비밀".into(),
            }),
            event(6, EventBody::ToolCommand {
                step_id: "impl".into(),
                role: "dev".into(),
                command: "npm run lint".into(),
                exit_code: Some(2),
                output: String::new(),
            }),
            event(7, EventBody::GuardrailBlocked {
                step_id: "impl".into(),
                role: "dev".into(),
                rule: "protected_path".into(),
                target: ".env".into(),
                detail: "보호 경로".into(),
            }),
            event(8, EventBody::HookResult { step_id: "impl".into(), role: "dev".into(), phase: HookPhase::PreExit, result: hook }),
            event(9, EventBody::StepCompleted { step_id: "impl".into(), role: "dev".into() }),
            event(10, EventBody::ApprovalRequested {
                step_id: "approve".into(),
                role: "human".into(),
                summary: "검토해 주세요".into(),
                design_previews: Vec::new(),
            }),
            event(11, EventBody::RepoAttached {
                source: "D:/secret/place".into(),
                base: "abc".into(),
                base_branch: None,
                branch: "nexus/0123456789ab".into(),
                dirty: 0,
            }),
        ]
    }

    #[test]
    fn summary_lines() {
        let events = sample();
        let (lines, next) = lines(&events, 0);
        assert_eq!(next, 11);
        let find = |needle: &str| lines.iter().filter(|l| l.contains(needle)).count();
        // 시작 줄에 시뮬레이션 표시, 목표는 첫 줄만
        assert_eq!(find("시뮬레이션 에이전트"), 1);
        assert!(!lines.iter().any(|l| l.contains("둘째 줄")));
        assert_eq!(find("단계 시작: 구현"), 1);
        assert_eq!(find("단계 끝: impl"), 1);
        assert_eq!(find("명령 성공: $ npm test"), 1);
        assert_eq!(find("명령 실패(종료 코드 2): $ npm run lint"), 1);
        assert_eq!(find("가드레일 차단(protected_path): .env"), 1);
        assert_eq!(find("검증 실패(최종 검증): ✗ npm test"), 1);
        assert_eq!(find("승인 요청: approve"), 1);
        // 에이전트 메시지는 한 줄로 펴진다. 명령 출력과 저장소 원본 경로는 싣지 않는다.
        assert_eq!(find("에이전트(dev): 여러 줄 메시지"), 1);
        assert!(lines.iter().all(|l| !l.contains('\n')));
        assert!(!lines.iter().any(|l| l.contains("출력 내용") || l.contains("D:/secret")));
        assert_eq!(find("저장소 연결: 결과 브랜치 nexus/0123456789ab"), 1);
        // 스킬 로드처럼 알 필요 없는 이벤트는 줄을 만들지 않는다.
        assert_eq!(lines.len(), 10);
        assert!(lines[0].starts_with("#1 "));

        // after_seq 뒤만 나온다.
        let (after, next) = super::lines(&events, 7);
        assert_eq!(next, 11);
        assert_eq!(after.len(), 4);
        assert!(after[0].starts_with("#8 "));
        let (none, next) = super::lines(&events, 11);
        assert!(none.is_empty());
        assert_eq!(next, 11);
    }

    #[test]
    fn long_runs_are_cut_at_200_lines_and_continue() {
        let events: Vec<RunEvent> = (1..=300)
            .map(|seq| event(seq, EventBody::StepCompleted { step_id: format!("s{seq}"), role: "dev".into() }))
            .collect();
        let (first, next) = lines(&events, 0);
        assert_eq!(first.len(), 200);
        assert_eq!(next, 200, "끊긴 자리(마지막으로 넣은 이벤트)");
        assert!(first[199].starts_with("#200 "));
        let (rest, next) = lines(&events, next);
        assert_eq!(rest.len(), 100);
        assert!(rest[0].starts_with("#201 "));
        assert_eq!(next, 300);
    }

    #[test]
    fn summaries_stay_under_64kb_and_long_messages_are_cut() {
        let text = "가".repeat(5_000);
        let events: Vec<RunEvent> = (1..=150)
            .map(|seq| event(seq, EventBody::AgentMessage { step_id: "a".into(), role: "dev".into(), text: text.clone() }))
            .collect();
        let (lines, next) = lines(&events, 0);
        let bytes: usize = lines.iter().map(|l| l.len() + 1).sum();
        assert!(bytes <= MAX_BYTES, "{bytes}");
        assert!(lines.len() < 150);
        assert_eq!(next, lines.len() as u64);
        // 한 메시지는 500자에서 잘린다.
        assert!(lines[0].chars().count() < 520, "{}", lines[0].chars().count());
        assert!(lines[0].ends_with('…'));
    }

    #[test]
    fn approval_is_pending_until_answered() {
        let mut events = sample();
        assert_eq!(pending_approval(&events), Some("approve".into()));
        events.push(event(12, EventBody::ApprovalResolved {
            step_id: "approve".into(),
            role: "human".into(),
            approved: false,
            reason: Some("다시\n하세요".into()),
            by: None,
        }));
        assert_eq!(pending_approval(&events), None);
        let (lines, _) = lines(&events, 11);
        assert_eq!(lines, ["#12 반려됨: approve · 사유: 다시 하세요"]);
    }
}
