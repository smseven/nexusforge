use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use nexus_core::{config::HarnessConfig, engine::{Engine, Run}, engines::ChatModel,
    model::{EventBody, RunStatus}, provider::LlmProvider, skills::SkillRegistry, sop::parse_sop};

struct Model {
    replies: Mutex<VecDeque<String>>,
    prompts: Mutex<Vec<String>>,
}

#[async_trait]
impl ChatModel for Model {
    fn name(&self) -> &str { "test-model" }
    async fn complete(&self, prompt: &str) -> anyhow::Result<String> {
        self.prompts.lock().unwrap().push(prompt.to_string());
        self.replies.lock().unwrap().pop_front().ok_or_else(|| anyhow::anyhow!("no reply"))
    }
}

fn setup(replies: &[&str]) -> (Engine, Arc<Model>, Arc<Run>) {
    let model = Arc::new(Model { replies: Mutex::new(replies.iter().map(|s| s.to_string()).collect()), prompts: Mutex::new(Vec::new()) });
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

async fn wait_approval(run: &Run) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !run.events().iter().any(|e| matches!(e.body, EventBody::ApprovalRequested { .. })) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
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
