use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use nexus_core::{config::HarnessConfig, engine::{Engine, Run}, engines::ChatModel,
    model::{EventBody, RunStatus}, provider::LlmProvider, skills::SkillRegistry, sop::parse_sop};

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
    assert!(prompts[1].contains("Builder") && prompts[1].contains("plan ready") && prompts[1].contains("Human approval: true"));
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
async fn a_failed_run_resumes_from_the_failed_step_and_rejection_asks_again() {
    // 형식이 틀린 답이 한도(2번 다시 받기)를 넘어 plan 이 실패한다. 재개하면 plan 부터 다시 하고, 앞의 실패 사유를 알려 준다.
    let (engine, model, run) = setup(&[
        "not json",
        "still not json",
        "never json",
        r#"{"actions":[{"type":"say","text":"planned"}],"done":true}"#,
        r#"{"actions":[{"type":"write","path":"app.mjs","content":"export const v = 1;"}],"done":true}"#,
    ]);
    let engine = Arc::new(engine);
    engine.execute(run.clone(), sop(), "goal".into()).await;
    assert_eq!(run.status(), RunStatus::Failed);
    assert_eq!(sop().steps[run.prepare_resume(&sop()).unwrap()].id, "plan");
    let task = tokio::spawn({ let (engine, run) = (engine.clone(), run.clone()); async move { engine.resume(run, sop(), "goal".into(), 0).await } });
    wait_approval(&run).await;
    assert!(model.prompts.lock().unwrap()[3].contains("An earlier attempt failed"));
    // 반려하면 다시 실패한다. 재개하면 같은 승인을 다시 요청할 뿐 건너뛰지 않는다.
    assert!(run.resolve_approval("approve", false));
    task.await.unwrap();
    assert_eq!(run.status(), RunStatus::Failed);
    let from = run.prepare_resume(&sop()).unwrap();
    assert_eq!(sop().steps[from].id, "approve");
    let task = tokio::spawn({ let run = run.clone(); async move { engine.resume(run, sop(), "goal".into(), from).await } });
    wait_until(&run, |ev| count(ev, |b| matches!(b, EventBody::ApprovalRequested { .. })) == 2).await;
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
