use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use nexus_core::{config::HarnessConfig, engine::{Engine, Run}, engines::ChatModel,
    model::{Actor, EventBody, RunStatus}, provider::LlmProvider, skills::SkillRegistry, sop::parse_sop};

struct Model {
    replies: Mutex<VecDeque<String>>,
    prompts: Mutex<Vec<String>>,
    /// 첫 호출은 응답하지 않는다(엔진 응답 대기 중 중단을 시험한다).
    hang_first: AtomicBool,
}

#[async_trait]
impl ChatModel for Model {
    fn name(&self) -> &str { "test-model" }
    async fn complete(&self, prompt: &str) -> anyhow::Result<String> {
        self.prompts.lock().unwrap().push(prompt.to_string());
        if self.hang_first.swap(false, Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        self.replies.lock().unwrap().pop_front().ok_or_else(|| anyhow::anyhow!("no reply"))
    }
}

fn setup(replies: &[&str]) -> (Engine, Arc<Model>, Arc<Run>) {
    let model = Arc::new(Model { replies: Mutex::new(replies.iter().map(|s| s.to_string()).collect()), prompts: Mutex::new(Vec::new()), hang_first: AtomicBool::new(false) });
    let config = HarnessConfig::parse(r#"
[sandbox]
runtime = "host"
allowed_commands = ["node"]
[hooks.post_edit]
javascript = ["node --check {file}"]
[exit_criteria]
require_hooks_pass = true
max_self_heal_retries = 3
"#).unwrap();
    let engine = Engine { harness_name: "explicit-host-test".into(), config, skills: SkillRegistry::default(),
        provider: Arc::new(LlmProvider(model.clone())), pace_ms: 0 };
    let dir = std::env::temp_dir().join(format!("nexus-llm-{}", uuid::Uuid::new_v4()));
    let run = Run::new("live", &dir).unwrap();
    (engine, model, run)
}

fn sop() -> nexus_core::model::Sop {
    parse_sop(r#"
id: live
name: Live
description: test
roles:
  - { id: planner, name: Planner, title: Plan, kind: orchestrator }
  - { id: human, name: Human, title: Approve, kind: human }
  - { id: builder, name: Builder, title: Build, kind: agent }
  - { id: harness, name: Harness, title: Verify, kind: harness }
steps:
  - { id: plan, role: planner, title: Plan, handoff: [{ to: human, artifact: plan.md }] }
  - { id: approve, role: human, title: Approve, gate: approval }
  - { id: build, role: builder, title: Build, verify: harness }
  - { id: exit, role: harness, title: Exit, gate: exit }
"#).unwrap()
}

async fn wait_until(run: &Run, done: impl Fn(&[nexus_core::model::RunEvent]) -> bool) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !done(&run.events()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
}

fn count(events: &[nexus_core::model::RunEvent], f: impl Fn(&EventBody) -> bool) -> usize {
    events.iter().filter(|e| f(&e.body)).count()
}

async fn wait_approval(run: &Run) {
    wait_until(run, |ev| count(ev, |b| matches!(b, EventBody::ApprovalRequested { .. })) > 0).await;
}

#[tokio::test]
async fn real_provider_waits_for_approval_shares_artifacts_and_heals() {
    let (engine, model, run) = setup(&[
        r#"{"actions":[{"type":"write","path":"plan.md","content":"approved contract"},{"type":"say","text":"plan ready"}],"done":true}"#,
        r#"{"actions":[{"type":"read","path":"plan.md"}],"done":false}"#,
        r#"{"actions":[{"type":"write","path":"app.mjs","content":"const = broken;"}],"done":true}"#,
        r#"{"actions":[{"type":"write","path":"app.mjs","content":"export const value = 42;"}],"done":true}"#,
    ]);
    let task = tokio::spawn({ let run = run.clone(); async move { engine.execute(run, sop(), "PRD with design stack".into()).await } });
    wait_approval(&run).await;
    assert_eq!(model.prompts.lock().unwrap().len(), 1);
    assert!(!run.workspace().join("app.mjs").exists());
    assert!(run.resolve_approval("approve", true));
    tokio::time::timeout(Duration::from_secs(30), task).await.unwrap().unwrap();
    assert_eq!(run.status(), RunStatus::Completed);
    let prompts = model.prompts.lock().unwrap();
    assert!(prompts[1].contains("Builder") && prompts[1].contains("plan ready") && prompts[1].contains("Human approval: approved"));
    assert!(prompts[2].contains("approved contract"));
    assert!(run.events().iter().any(|e| matches!(&e.body, EventBody::SelfHealRetry { step_id, .. } if step_id == "build")));
    assert_eq!(std::fs::read_to_string(run.workspace().join("app.mjs")).unwrap(), "export const value = 42;");
}

#[tokio::test]
async fn rejection_prevents_implementation_and_duplicate_approval() {
    let (engine, model, run) = setup(&[r#"{"actions":[{"type":"say","text":"review design"}],"done":true}"#]);
    let task = tokio::spawn({ let run = run.clone(); async move { engine.execute(run, sop(), "goal".into()).await } });
    wait_approval(&run).await;
    assert!(run.resolve_approval("approve", false));
    assert!(!run.resolve_approval("approve", true));
    task.await.unwrap();
    assert_eq!(run.status(), RunStatus::Failed);
    assert_eq!(model.prompts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn approval_records_who_resolved_it() {
    let (engine, _, run) = setup(&[r#"{"actions":[{"type":"say","text":"review design"}],"done":true}"#]);
    let task = tokio::spawn({ let run = run.clone(); async move { engine.execute(run, sop(), "goal".into()).await } });
    wait_approval(&run).await;
    let actor = Actor { account_id: "acc-1".into(), name: "홍길동".into() };
    assert!(run.resolve_approval_by("approve", false, Some("범위가 넓다".into()), Some(actor.clone())));
    task.await.unwrap();
    let events = run.events();
    assert!(matches!(&events[0].body, EventBody::RunStarted { requested_by: None, .. }), "로컬에서 시작한 실행에는 요청자가 없다");
    let by = events.iter().find_map(|e| match &e.body {
        EventBody::ApprovalResolved { by, reason, .. } => Some((by.clone(), reason.clone())),
        _ => None,
    });
    assert_eq!(by, Some((Some(actor), Some("범위가 넓다".to_string()))));
}

#[tokio::test]
async fn malformed_reply_and_blocked_done_are_not_success() {
    for replies in [vec!["I am done"], vec![r#"{"actions":[{"type":"write","path":"../escape.md","content":"bad"}],"done":true}"#]] {
        let (engine, _, run) = setup(&replies);
        engine.execute(run.clone(), sop(), "goal".into()).await;
        assert_eq!(run.status(), RunStatus::Failed);
        assert!(!run.events().iter().any(|e| matches!(e.body, EventBody::ApprovalRequested { .. })));
    }
}

#[tokio::test]
async fn long_action_results_keep_the_prd_and_role_instructions() {
    let read = r#"{"actions":[{"type":"read","path":"context.md"}],"done":false}"#;
    let (engine, model, run) = setup(&[read, read, read, read, read, r#"{"actions":[],"done":true}"#]);
    std::fs::write(run.workspace().join("context.md"), "x".repeat(10_000)).unwrap();
    let mut sop = sop();
    sop.steps.retain(|s| s.id == "plan" || s.id == "exit");
    engine.execute(run.clone(), sop, "PINNED_PRD_AND_DESIGN_STACK".into()).await;
    assert_eq!(run.status(), RunStatus::Completed);
    let prompts = model.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 6);
    assert!(prompts.last().unwrap().contains("PINNED_PRD_AND_DESIGN_STACK"));
    assert!(prompts.last().unwrap().contains("Your role: Planner"));
}

#[tokio::test]
async fn stop_during_approval_then_resume_asks_again_without_redoing_finished_steps() {
    let (engine, model, run) = setup(&[
        r#"{"actions":[{"type":"write","path":"plan.md","content":"contract"}],"done":true}"#,
        r#"{"actions":[{"type":"write","path":"app.mjs","content":"export const value = 1;"}],"done":true}"#,
    ]);
    let engine = Arc::new(engine);
    let task = tokio::spawn({ let (engine, run) = (engine.clone(), run.clone()); async move { engine.execute(run, sop(), "goal".into()).await } });
    wait_approval(&run).await;
    assert!(run.prepare_resume(&sop()).is_err(), "a running run cannot be resumed");
    assert!(run.request_stop());
    assert!(!run.request_stop(), "second stop request is refused");
    tokio::time::timeout(Duration::from_secs(10), task).await.unwrap().unwrap();
    assert_eq!(run.status(), RunStatus::Stopped);
    assert!(!run.resolve_approval("approve", true), "the pending approval is withdrawn");
    assert!(matches!(&run.events().last().unwrap().body, EventBody::RunStopped { step_id, .. } if step_id == "approve"));

    let from = run.prepare_resume(&sop()).unwrap();
    assert!(run.prepare_resume(&sop()).is_err(), "cannot resume twice");
    let task = tokio::spawn({ let run = run.clone(); async move { engine.resume(run, sop(), "goal".into(), from).await } });
    wait_until(&run, |ev| count(ev, |b| matches!(b, EventBody::ApprovalRequested { .. })) == 2).await;
    assert!(run.resolve_approval("approve", true));
    tokio::time::timeout(Duration::from_secs(10), task).await.unwrap().unwrap();
    assert_eq!(run.status(), RunStatus::Completed);
    let events = run.events();
    assert_eq!(count(&events, |b| matches!(b, EventBody::StepStarted { step_id, .. } if step_id == "plan")), 1);
    assert_eq!(count(&events, |b| matches!(b, EventBody::RunResumed { step_id, .. } if step_id == "approve")), 1);
    assert_eq!(model.prompts.lock().unwrap().len(), 2);
    assert!(run.workspace().join("app.mjs").exists());
}

#[tokio::test]
async fn stop_interrupts_a_waiting_engine_call_and_resume_redoes_that_step() {
    let (engine, model, run) = setup(&[r#"{"actions":[{"type":"say","text":"planned"}],"done":true}"#]);
    model.hang_first.store(true, Ordering::SeqCst);
    let mut sop = sop();
    sop.steps.retain(|s| s.id == "plan" || s.id == "exit");
    let engine = Arc::new(engine);
    let task = tokio::spawn({ let (engine, run, sop) = (engine.clone(), run.clone(), sop.clone()); async move { engine.execute(run, sop, "goal".into()).await } });
    wait_until(&run, |_| model.prompts.lock().unwrap().len() == 1).await;
    assert!(run.request_stop());
    tokio::time::timeout(Duration::from_secs(5), task).await.expect("stop must not wait for the engine").unwrap();
    assert_eq!(run.status(), RunStatus::Stopped);
    assert!(matches!(&run.events().last().unwrap().body, EventBody::RunStopped { step_id, .. } if step_id == "plan"));

    let from = run.prepare_resume(&sop).unwrap();
    engine.resume(run.clone(), sop, "goal".into(), from).await;
    assert_eq!(run.status(), RunStatus::Completed);
    let prompts = model.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    assert!(prompts[1].contains("Run stopped (by the user, or because the server shut down) during step 'plan'"));
}

#[tokio::test]
async fn a_failed_run_resumes_from_the_failed_step_and_rejection_reworks_before_asking_again() {
    // 형식이 틀린 답이 한도(2번 다시 받기)를 넘어 plan 이 실패한다. 재개하면 plan 부터 다시 하고, 앞의 실패 사유를 알려 준다.
    let (engine, model, run) = setup(&[
        "not json",
        "still not json",
        "never json",
        r#"{"actions":[{"type":"say","text":"planned"}],"done":true}"#,
        r#"{"actions":[{"type":"say","text":"replanned"}],"done":true}"#,
        r#"{"actions":[{"type":"write","path":"app.mjs","content":"export const v = 1;"}],"done":true}"#,
    ]);
    let engine = Arc::new(engine);
    engine.execute(run.clone(), sop(), "goal".into()).await;
    assert_eq!(run.status(), RunStatus::Failed);
    assert_eq!(sop().steps[run.prepare_resume(&sop()).unwrap()].id, "plan");
    let task = tokio::spawn({ let (engine, run) = (engine.clone(), run.clone()); async move { engine.resume(run, sop(), "goal".into(), 0).await } });
    wait_approval(&run).await;
    assert!(model.prompts.lock().unwrap()[3].contains("An earlier attempt failed"));
    // 사유를 적어 반려하면 실패한다. 재개하면 앞의 작업 단계(plan)로 돌아가 사유를 받아 다시 하고, 승인을 다시 요청한다.
    assert!(run.resolve_approval_with("approve", false, Some("  화면 흐름이 빠졌습니다  ".into())));
    task.await.unwrap();
    assert_eq!(run.status(), RunStatus::Failed);
    let resolved = run.events().iter().find_map(|e| match &e.body {
        EventBody::ApprovalResolved { reason, .. } => Some(reason.clone()),
        _ => None,
    });
    assert_eq!(resolved, Some(Some("화면 흐름이 빠졌습니다".to_string())));
    let from = run.prepare_resume(&sop()).unwrap();
    assert_eq!(sop().steps[from].id, "plan", "반려된 결과물로 승인만 다시 묻지 않는다");
    let task = tokio::spawn({ let run = run.clone(); async move { engine.resume(run, sop(), "goal".into(), from).await } });
    wait_until(&run, |ev| count(ev, |b| matches!(b, EventBody::ApprovalRequested { .. })) == 2).await;
    {
        let prompts = model.prompts.lock().unwrap();
        let redo = prompts.last().unwrap();
        assert!(redo.contains("REJECTED. Reason given by the reviewer: 화면 흐름이 빠졌습니다"), "{redo}");
        assert!(redo.contains("You already completed this step once"), "{redo}");
    }
    assert!(!run.workspace().join("app.mjs").exists(), "nothing is built before approval");
    assert!(run.resolve_approval("approve", true));
    task.await.unwrap();
    assert_eq!(run.status(), RunStatus::Completed);
}

#[tokio::test]
async fn a_malformed_reply_is_sent_back_and_the_next_valid_reply_continues() {
    let (engine, model, run) = setup(&[
        r#"{"actions":[{"type":"run_tests"}],"done":true}"#,
        r#"{"actions":[{"type":"say","text":"planned"}],"done":true}"#,
    ]);
    let mut sop = sop();
    sop.steps.retain(|s| s.id == "plan" || s.id == "exit");
    engine.execute(run.clone(), sop, "goal".into()).await;
    assert_eq!(run.status(), RunStatus::Completed);
    let prompts = model.prompts.lock().unwrap();
    assert!(prompts[1].contains("Your last reply was rejected") && prompts[1].contains("unknown variant"), "{}", prompts[1]);
}

/// 재작업 단계를 다시 하던 중에 멈추면, 재개는 그 재작업 단계부터다(이미 한 번 끝낸 단계라도).
#[tokio::test]
async fn stopping_during_rework_resumes_that_rework_step() {
    let (engine, model, run) = setup(&[
        r#"{"actions":[{"type":"say","text":"planned"}],"done":true}"#,
        r#"{"actions":[{"type":"say","text":"replanned"}],"done":true}"#,
        r#"{"actions":[{"type":"say","text":"replanned again"}],"done":true}"#,
        r#"{"actions":[{"type":"write","path":"app.mjs","content":"export const v = 1;"}],"done":true}"#,
    ]);
    let engine = Arc::new(engine);
    let task = tokio::spawn({ let (engine, run) = (engine.clone(), run.clone()); async move { engine.execute(run, sop(), "goal".into()).await } });
    wait_approval(&run).await;
    assert!(run.resolve_approval("approve", false));
    task.await.unwrap();
    let from = run.prepare_resume(&sop()).unwrap();
    assert_eq!(sop().steps[from].id, "plan");
    model.hang_first.store(true, Ordering::SeqCst);
    let task = tokio::spawn({ let (engine, run) = (engine.clone(), run.clone()); async move { engine.resume(run, sop(), "goal".into(), from).await } });
    wait_until(&run, |_| model.prompts.lock().unwrap().len() == 2).await;
    assert!(run.request_stop());
    task.await.unwrap();
    assert_eq!(run.status(), RunStatus::Stopped);
    let from = run.prepare_resume(&sop()).unwrap();
    assert_eq!(sop().steps[from].id, "plan", "멈춘 재작업 단계를 건너뛰고 승인으로 가지 않는다");
}

/// 완료 조건을 못 채우면, 재개는 완료 게이트 앞의 작업 단계로 돌아가 고친 뒤 다시 판정한다.
#[tokio::test]
async fn unmet_exit_criteria_resume_from_the_step_before_the_gate() {
    let (engine, model, run) = setup(&[
        r#"{"actions":[{"type":"say","text":"planned"}],"done":true}"#,
        r#"{"actions":[{"type":"write","path":"app.mjs","content":"export const v = 1;"}],"done":true}"#,
        r#"{"actions":[{"type":"write","path":"app.test.mjs","content":"import test from 'node:test';\ntest('ok', () => {});\n"}],"done":true}"#,
    ]);
    let mut engine = engine;
    // 테스트 파일이 있어야 통과하는 최종 검증
    engine.config.hooks.pre_exit = vec!["node app.test.mjs".into()];
    let engine = Arc::new(engine);
    let task = tokio::spawn({ let (engine, run) = (engine.clone(), run.clone()); async move { engine.execute(run, sop(), "goal".into()).await } });
    wait_approval(&run).await;
    assert!(run.resolve_approval("approve", true));
    task.await.unwrap();
    // 테스트 파일이 없어 최종 검증이 실패한다.
    let met = run.events().iter().rev().find_map(|e| match &e.body {
        EventBody::ExitChecked { met, .. } => Some(*met),
        _ => None,
    });
    assert_eq!(met, Some(false));
    assert_eq!(run.status(), RunStatus::Failed);
    let from = run.prepare_resume(&sop()).unwrap();
    assert_eq!(sop().steps[from].id, "build", "완료 게이트만 다시 돌리지 않는다");
    engine.resume(run.clone(), sop(), "goal".into(), from).await;
    let prompts = model.prompts.lock().unwrap();
    assert!(prompts.last().unwrap().contains("Exit criteria NOT met"), "{}", prompts.last().unwrap());
    assert_eq!(run.status(), RunStatus::Completed);
}

/// 깨진 .mjs 를 쓴 뒤 비검사 파일(README.md)이나 다른 정상 .mjs 를 써도, 깨진 파일을 고칠 때까지 완료되지 않는다.
#[tokio::test]
async fn writing_unrelated_files_cannot_clear_failing_post_edit_hook() {
    let (mut engine, _model, run) = setup(&[
        r#"{"actions":[{"type":"say","text":"planned"}],"done":true}"#,
        // 1) 문법이 틀린 파일 -> post_edit 실패 (failures = 1)
        r#"{"actions":[{"type":"write","path":"broken.mjs","content":"export const x = (;" }],"done":false}"#,
        // 2) 검사 훅이 없는 README.md 만 쓰고 done: true -> broken.mjs 함께 재검사돼 여전히 실패 (failures = 2)
        r##"{"actions":[{"type":"write","path":"README.md","content":"# hi"}],"done":true}"##,
        // 3) 다른 정상 .mjs 를 쓰고 done: true -> broken.mjs 도 함께 재검사돼 실패 (failures = 3)
        r#"{"actions":[{"type":"write","path":"dummy.mjs","content":"export const y = 1;"}],"done":true}"#,
        // 4) broken.mjs 를 실제로 고치고 done: true -> 통과
        r#"{"actions":[{"type":"write","path":"broken.mjs","content":"export const x = 1;"}],"done":true}"#,
    ]);
    engine.config.exit_criteria.max_self_heal_retries = 5;
    let engine = Arc::new(engine);
    let task = tokio::spawn({ let (engine, run) = (engine.clone(), run.clone()); async move { engine.execute(run, sop(), "goal".into()).await } });
    wait_approval(&run).await;
    assert!(run.resolve_approval("approve", true));
    task.await.unwrap();
    assert_eq!(run.status(), RunStatus::Completed);
    let fixed = std::fs::read_to_string(run.workspace().join("broken.mjs")).unwrap();
    assert_eq!(fixed, "export const x = 1;", "깨진 파일이 실제로 고쳐져야 끝난다");
}
