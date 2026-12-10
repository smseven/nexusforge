//! 요구사항 추적: 완료 게이트가 목표의 요구사항 ID 마다 테스트와 실제 검증 출력으로 판정한다.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use nexus_core::config::HarnessConfig;
use nexus_core::engine::{Engine, Run};
use nexus_core::model::{EventBody, ExitItem, RunStatus};
use nexus_core::provider::{AgentAction, AgentProvider, StepContext};
use nexus_core::requirements::{RequirementItem, Verdict};
use nexus_core::skills::SkillRegistry;
use nexus_core::sop::load_sops;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn data_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nexusforge-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

const GOAL: &str = "장바구니 합계 기능\n\n## PRD\n### 인수 조건\n- AC-1: 합계는 (가격 × 수량)의 합이다.\n- AC-2: 수량이 0 이하면 오류를 낸다.\n";

const SOURCE: &str = "export function total(items) {\n  let sum = 0;\n  for (const item of items) {\n    if (item.quantity <= 0) throw new Error('quantity');\n    sum += item.price * item.quantity;\n  }\n  return sum;\n}\n";

const TEST_HEAD: &str = "import assert from 'node:assert/strict';\nimport { test } from 'node:test';\nimport { total } from '../src/cart.mjs';\n\n";
const TEST_AC1: &str = "test('AC-1: 합계는 가격과 수량의 곱을 더한 값이다', () => {\n  assert.equal(total([{ price: 100, quantity: 2 }, { price: 50, quantity: 1 }]), 250);\n});\n";
const TEST_AC2: &str = "test('AC-2: 수량이 0 이하면 오류', () => {\n  assert.throws(() => total([{ price: 100, quantity: 0 }]));\n});\n";
/// ID 를 달지 않은 테스트. 같은 동작을 검사해도 요구사항의 근거로 치지 않는다.
const TEST_UNNAMED: &str = "test('수량이 0 이하면 오류', () => {\n  assert.throws(() => total([{ price: 100, quantity: 0 }]));\n});\n";
/// AC-2 를 단 테스트가 실패한다.
const TEST_AC2_WRONG: &str = "test('AC-2: 수량이 0 이하면 오류', () => {\n  assert.equal(total([{ price: 100, quantity: 0 }]), 0);\n});\n";

/// 구현 단계에서 소스와 정해 둔 테스트 파일을 쓰는 에이전트.
struct Writes(String);

#[async_trait]
impl AgentProvider for Writes {
    fn name(&self) -> &str {
        "writes"
    }
    async fn act(&self, ctx: &StepContext<'_>) -> anyhow::Result<Vec<AgentAction>> {
        Ok(if ctx.step.id == "implement" {
            vec![
                AgentAction::Write { path: "src/cart.mjs".into(), content: SOURCE.into() },
                AgentAction::Write { path: "test/cart.test.mjs".into(), content: self.0.clone() },
                // 말로만 하는 완료 선언은 판정에 쓰이지 않는다.
                AgentAction::Say("AC-1 과 AC-2 를 모두 구현하고 검증했습니다.".into()),
            ]
        } else {
            vec![AgentAction::Say("ok".into())]
        })
    }
}

struct Outcome {
    status: RunStatus,
    requirements: Option<(bool, Vec<RequirementItem>)>,
    exit: Option<(bool, Vec<ExitItem>)>,
}

async fn run(name: &str, tests: &str, goal: &str, required: bool) -> Outcome {
    let mut config = HarnessConfig::load(&root()).unwrap();
    config.sandbox.runtime = nexus_core::config::Runtime::Host;
    config.exit_criteria.require_requirements = required;
    let engine = Engine {
        harness_name: "project".into(),
        config,
        skills: SkillRegistry::load(&root()).unwrap(),
        provider: Arc::new(Writes(format!("{TEST_HEAD}{tests}"))),
        pace_ms: 0,
    };
    let sop = load_sops(&root()).unwrap().into_iter().find(|s| s.id == "fullstack-feature").unwrap();
    let run = Run::new(&sop.id, &data_dir(name)).unwrap();
    let approver = {
        let run = run.clone();
        tokio::spawn(async move {
            loop {
                for e in run.events() {
                    if let EventBody::ApprovalRequested { step_id, .. } = &e.body {
                        run.resolve_approval(step_id, true);
                    }
                }
                if run.status() != RunStatus::Running {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
    };
    engine.execute(run.clone(), sop, goal.into()).await;
    approver.await.unwrap();
    let events = run.events();
    Outcome {
        status: run.status(),
        requirements: events.iter().find_map(|e| match &e.body {
            EventBody::RequirementsChecked { required, items, .. } => Some((*required, items.clone())),
            _ => None,
        }),
        exit: events.iter().find_map(|e| match &e.body {
            EventBody::ExitChecked { met, items, .. } => Some((*met, items.clone())),
            _ => None,
        }),
    }
}

fn verdicts(items: &[RequirementItem]) -> Vec<(&str, Verdict)> {
    items.iter().map(|i| (i.id.as_str(), i.status)).collect()
}

fn requirement_check(items: &[ExitItem]) -> Option<&ExitItem> {
    items.iter().find(|i| i.label.contains("요구사항"))
}

#[tokio::test]
async fn every_requirement_with_a_passing_named_test_meets_the_gate() {
    let out = run("req-met", &format!("{TEST_AC1}{TEST_AC2}"), GOAL, true).await;
    let (required, items) = out.requirements.expect("요구사항 판정이 기록돼야 한다");
    assert!(required);
    assert_eq!(verdicts(&items), [("AC-1", Verdict::Verified), ("AC-2", Verdict::Verified)], "실제 node --test 출력에서 통과를 읽는다");
    assert_eq!(items[0].tests, ["test/cart.test.mjs"]);
    assert_eq!(items[0].text, "합계는 (가격 × 수량)의 합이다.");
    let (met, exit) = out.exit.unwrap();
    assert!(met, "{exit:?}");
    let check = requirement_check(&exit).unwrap();
    assert!(check.ok && check.label == "요구사항 2개 모두 테스트로 검증", "{check:?}");
    assert_eq!(out.status, RunStatus::Completed);
}

#[tokio::test]
async fn a_requirement_without_a_named_test_fails_the_gate_even_if_the_agent_says_done() {
    // 같은 동작을 검사하는 테스트가 있고 검증도 모두 통과하지만, AC-2 를 단 테스트는 없다.
    let out = run("req-untested", &format!("{TEST_AC1}{TEST_UNNAMED}"), GOAL, true).await;
    let (_, items) = out.requirements.unwrap();
    assert_eq!(verdicts(&items), [("AC-1", Verdict::Verified), ("AC-2", Verdict::Untested)]);
    let (met, exit) = out.exit.unwrap();
    assert!(!met);
    let check = requirement_check(&exit).unwrap();
    assert!(!check.ok && check.detail.contains("테스트 없음 1개") && check.detail.contains("AC-2"), "{check:?}");
    assert!(exit.iter().filter(|i| !i.label.contains("요구사항")).all(|i| i.ok), "다른 완료 조건은 모두 충족이다: {exit:?}");
    assert_eq!(out.status, RunStatus::Failed);
}

#[tokio::test]
async fn a_failing_named_test_marks_that_requirement_failed() {
    let out = run("req-failed", &format!("{TEST_AC1}{TEST_AC2_WRONG}"), GOAL, true).await;
    let (_, items) = out.requirements.unwrap();
    assert_eq!(verdicts(&items), [("AC-1", Verdict::Covered), ("AC-2", Verdict::Failed)], "검증 전체가 실패했으면 통과 줄도 확정하지 않는다");
    let (met, exit) = out.exit.unwrap();
    assert!(!met);
    assert!(requirement_check(&exit).unwrap().detail.contains("실패 1개"));
    assert_eq!(out.status, RunStatus::Failed);
}

#[tokio::test]
async fn without_the_setting_the_verdicts_are_recorded_but_do_not_block() {
    let out = run("req-optional", &format!("{TEST_AC1}{TEST_UNNAMED}"), GOAL, false).await;
    let (required, items) = out.requirements.unwrap();
    assert!(!required);
    assert_eq!(verdicts(&items), [("AC-1", Verdict::Verified), ("AC-2", Verdict::Untested)]);
    let (met, exit) = out.exit.unwrap();
    assert!(met && requirement_check(&exit).is_none(), "{exit:?}");
    assert_eq!(out.status, RunStatus::Completed);
}

#[tokio::test]
async fn a_goal_without_requirement_ids_is_left_alone() {
    let out = run("req-none", &format!("{TEST_AC1}{TEST_AC2}"), "장바구니 합계 기능. UTF-8 로 저장한다.", true).await;
    assert!(out.requirements.is_none(), "ID 를 붙여 적은 요구사항이 없으면 판정하지 않는다");
    let (met, exit) = out.exit.unwrap();
    assert!(met && requirement_check(&exit).is_none());
    assert_eq!(out.status, RunStatus::Completed);
}

#[test]
fn the_setting_is_not_written_when_off_so_older_snapshots_keep_their_hash() {
    let off = serde_json::to_value(HarnessConfig::default()).unwrap();
    assert!(off["exit_criteria"].get("require_requirements").is_none());
    let on = HarnessConfig::parse("[exit_criteria]\nrequire_requirements = true\n").unwrap();
    assert!(on.exit_criteria.require_requirements);
    assert_eq!(serde_json::to_value(&on).unwrap()["exit_criteria"]["require_requirements"], true);
    // 이 항목이 없던 때의 설정 JSON 을 읽어 다시 내보내면 같은 내용이다.
    let old = r#"{"sandbox":{"runtime":"host","image":"node:24-alpine","network":"none","memory_mb":1024,"cpus":2.0,"timeout_ms":30000,"allowed_commands":[]},"guardrails":{"blocked_commands":[],"blocked_paths":[],"scan_secrets":true},"hooks":{"pre_exit":[],"post_edit":{}},"exit_criteria":{"require_hooks_pass":true,"min_test_coverage":null,"coverage_regex":"x","max_self_heal_retries":3}}"#;
    let parsed: HarnessConfig = serde_json::from_str(old).unwrap();
    assert_eq!(serde_json::to_string(&parsed).unwrap(), old);
}
