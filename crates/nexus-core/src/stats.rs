//! 실행 통계. 감사 로그에서 하네스가 실제로 한 판정과 엔진 호출을 집계한다.
//! 시뮬레이션 에이전트의 실행은 실제 AI 실행과 섞지 않고 따로 센다.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde::Serialize;
use serde_json::Value;

use crate::insights::{Proposal, ProposalStore, Status};

/// 실행 묶음 하나의 집계. 비율은 화면에서 계산한다(분모가 0 인지 알 수 있게 개수를 그대로 준다).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    /// 실행과 대화의 수
    pub runs: usize,
    pub sop_runs: usize,
    pub completed: usize,
    pub failed: usize,
    /// 파일을 바꾼 뒤 처음 돌린 검증의 수와, 그때 바로 통과한 수
    pub first_checks: usize,
    pub first_passed: usize,
    /// 처음 검증에 실패한 단계(지시)의 수와, 그 안에서 고쳐서 통과한 수
    pub heal_needed: usize,
    pub healed: usize,
    pub blocked: usize,
    pub circuit_opens: usize,
}

impl Group {
    fn add(&mut self, other: &Group) {
        self.runs += other.runs;
        self.sop_runs += other.sop_runs;
        self.completed += other.completed;
        self.failed += other.failed;
        self.first_checks += other.first_checks;
        self.first_passed += other.first_passed;
        self.heal_needed += other.heal_needed;
        self.healed += other.healed;
        self.blocked += other.blocked;
        self.circuit_opens += other.circuit_opens;
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepStat {
    pub sop_id: String,
    pub step_id: String,
    pub title: String,
    pub count: usize,
    pub avg_ms: u64,
    /// 단계 한 번에 엔진과 주고받은 평균 횟수
    pub avg_calls: f64,
    pub max_calls: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineStat {
    pub engine: String,
    pub calls: usize,
    pub failures: usize,
    pub avg_ms: u64,
    /// 프롬프트 길이를 기록한 호출의 평균. 예전 기록뿐이면 0.
    pub avg_prompt_chars: u64,
    /// 실패 종류별 횟수. 종류를 남기기 전의 기록은 "other" 다.
    pub errors: BTreeMap<String, usize>,
}

/// 승인한 개선 제안 하나의 전후 비교
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalEffect {
    pub id: String,
    pub title: String,
    pub resolved_ts: u64,
    pub before: Group,
    pub after: Group,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Dashboard {
    pub real: Group,
    pub simulated: Group,
    /// 실제 AI 로 돈 SOP 의 단계별 소요(사람 승인 단계 제외). 오래 걸린 것부터.
    pub steps: Vec<StepStat>,
    pub engines: Vec<EngineStat>,
    pub proposals: Vec<ProposalEffect>,
}

#[derive(Default)]
struct Segment {
    ts: u64,
    simulated: bool,
    group: Group,
}

#[derive(Default)]
struct EngineSum {
    calls: usize,
    failures: usize,
    ms: u64,
    prompt: u64,
    prompt_calls: u64,
    errors: BTreeMap<String, usize>,
}

#[derive(Default)]
struct StepSum {
    title: String,
    count: usize,
    ms: u64,
    calls: usize,
    max_calls: usize,
}

/// 진행 중인 단계(대화는 지시)
struct Open {
    step_id: String,
    title: String,
    ts: u64,
    calls: usize,
    /// 처음 검증의 결과. 아직 검증하지 않았으면 None.
    first: Option<bool>,
    last: bool,
    human: bool,
}

#[derive(Default)]
struct Totals {
    segments: Vec<Segment>,
    engines: HashMap<String, EngineSum>,
    steps: HashMap<(String, String), StepSum>,
}

fn close(open: Option<Open>, group: &mut Group) {
    if let Some(Open { first: Some(false), last, .. }) = open {
        group.heal_needed += 1;
        group.healed += usize::from(last);
    }
}

fn close_all(opens: &mut Vec<Open>, group: &mut Group) {
    for open in opens.drain(..) {
        close(Some(open), group);
    }
}

/// 진행 중인 단계에서 `step_id` 의 것을 꺼낸다.
fn take(opens: &mut Vec<Open>, step_id: &str) -> Option<Open> {
    let at = opens.iter().rposition(|o| o.step_id == step_id)?;
    Some(opens.remove(at))
}

/// 이벤트가 속한 진행 중인 단계. 단계 id 가 맞는 것이 없으면 가장 최근에 시작한 단계로 본다.
fn open_for<'a>(opens: &'a mut [Open], step_id: &str) -> Option<&'a mut Open> {
    let at = opens.iter().rposition(|o| o.step_id == step_id).or(opens.len().checked_sub(1))?;
    opens.get_mut(at)
}

fn read_run(text: &str, totals: &mut Totals) {
    let mut segment = Segment::default();
    let mut sop_id = String::new();
    // 병렬 묶음의 단계는 함께 진행 중이다. 단계마다 따로 센다.
    let mut opens: Vec<Open> = Vec::new();
    let mut started = false;
    for e in text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        let str_of = |key: &str| e.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
        let num = |key: &str| e.get(key).and_then(Value::as_u64).unwrap_or(0);
        let ts = num("ts");
        if segment.ts == 0 {
            segment.ts = ts;
        }
        match e.get("type").and_then(Value::as_str).unwrap_or_default() {
            "run.started" => {
                started = true;
                sop_id = str_of("sopId");
                segment.simulated = str_of("provider") == "simulated";
                segment.group.sop_runs = 1;
            }
            "chat.user" => started = true,
            // 완료한 SOP 를 대화로 이어 갔다. 앞부분과 따로 센다(앞은 시뮬레이션이었을 수 있다).
            "chat.continued" => {
                close_all(&mut opens, &mut segment.group);
                segment.group.runs = 1;
                totals.segments.push(std::mem::take(&mut segment));
                sop_id.clear();
                started = false;
            }
            // 재개하면 앞선 결과가 바뀔 수 있다. 마지막 결과만 센다.
            // 완료한 실행을 체크포인트로 되돌리면 멈춘 실행이다. 그동안 한 판정과 엔진 호출은 실제로 한 일이므로 그대로 센다.
            "run.resumed" | "checkpoint.restored" => (segment.group.completed, segment.group.failed) = (0, 0),
            "run.completed" => (segment.group.completed, segment.group.failed) = (1, 0),
            "run.failed" => {
                (segment.group.completed, segment.group.failed) = (0, 1);
                close_all(&mut opens, &mut segment.group);
            }
            "run.stopped" => close_all(&mut opens, &mut segment.group),
            "step.started" => {
                // 끝내지 못하고 다시 시작한 단계(재작업, 재개)는 앞의 것을 닫는다.
                close(take(&mut opens, &str_of("stepId")), &mut segment.group);
                opens.push(Open {
                    step_id: str_of("stepId"),
                    title: str_of("title"),
                    ts,
                    calls: 0,
                    first: None,
                    last: false,
                    human: false,
                });
            }
            "approval.requested" => {
                if let Some(step) = open_for(&mut opens, &str_of("stepId")) {
                    step.human = true;
                }
            }
            "step.completed" => {
                if let Some(step) = take(&mut opens, &str_of("stepId")) {
                    if !sop_id.is_empty() && !step.human && !segment.simulated {
                        let sum = totals.steps.entry((sop_id.clone(), step.step_id.clone())).or_default();
                        sum.title.clone_from(&step.title);
                        sum.count += 1;
                        sum.ms += ts.saturating_sub(step.ts);
                        sum.calls += step.calls;
                        sum.max_calls = sum.max_calls.max(step.calls);
                    }
                    close(Some(step), &mut segment.group);
                }
            }
            "guardrail.blocked" => segment.group.blocked += 1,
            "circuit.open" => segment.group.circuit_opens += 1,
            "hook.result" if e["phase"] == "post_edit" => {
                let ran = e["result"]["commands"].as_array().is_some_and(|c| !c.is_empty());
                let passed = e["result"]["passed"].as_bool().unwrap_or(false);
                // 검사할 것이 없던 파일(문서 등)은 통과로 치지 않는다. 통과율이 부풀지 않게 한다.
                if let (Some(step), true) = (open_for(&mut opens, &str_of("stepId")), ran || !passed) {
                    if step.first.is_none() {
                        step.first = Some(passed);
                        segment.group.first_checks += 1;
                        segment.group.first_passed += usize::from(passed);
                    }
                    step.last = passed;
                }
            }
            "engine.call" => {
                if let Some(step) = open_for(&mut opens, &str_of("stepId")) {
                    step.calls += 1;
                }
                let sum = totals.engines.entry(str_of("engine")).or_default();
                sum.calls += 1;
                sum.ms += num("durationMs");
                if num("promptChars") > 0 {
                    sum.prompt += num("promptChars");
                    sum.prompt_calls += 1;
                }
                if e["ok"].as_bool() == Some(false) {
                    sum.failures += 1;
                    let kind = e.get("error").and_then(Value::as_str).unwrap_or("other").to_string();
                    *sum.errors.entry(kind).or_default() += 1;
                }
            }
            _ => {}
        }
    }
    close_all(&mut opens, &mut segment.group);
    if started {
        segment.group.runs = 1;
        totals.segments.push(segment);
    }
}

/// `<data>/runs/*/audit.jsonl` 을 모두 읽어 집계한다.
pub fn dashboard(data_root: &Path) -> Dashboard {
    let mut totals = Totals::default();
    if let Ok(runs) = std::fs::read_dir(data_root.join("runs")) {
        for run in runs.flatten() {
            if let Ok(text) = std::fs::read_to_string(run.path().join("audit.jsonl")) {
                read_run(&text, &mut totals);
            }
        }
    }
    let mut out = Dashboard::default();
    for segment in &totals.segments {
        let group = if segment.simulated { &mut out.simulated } else { &mut out.real };
        group.add(&segment.group);
    }
    out.steps = totals
        .steps
        .into_iter()
        .map(|((sop_id, step_id), s)| StepStat {
            sop_id,
            step_id,
            title: s.title,
            count: s.count,
            avg_ms: s.ms / s.count.max(1) as u64,
            avg_calls: s.calls as f64 / s.count.max(1) as f64,
            max_calls: s.max_calls,
        })
        .collect();
    out.steps.sort_by(|a, b| b.avg_ms.cmp(&a.avg_ms).then_with(|| a.step_id.cmp(&b.step_id)));
    out.engines = totals
        .engines
        .into_iter()
        .map(|(engine, s)| EngineStat {
            engine,
            calls: s.calls,
            failures: s.failures,
            avg_ms: s.ms / s.calls.max(1) as u64,
            avg_prompt_chars: s.prompt.checked_div(s.prompt_calls).unwrap_or(0),
            errors: s.errors,
        })
        .collect();
    out.engines.sort_by(|a, b| b.calls.cmp(&a.calls).then_with(|| a.engine.cmp(&b.engine)));
    out.proposals = effects(&ProposalStore::new(data_root).list(), &totals.segments);
    out
}

/// 승인한 제안마다 승인 전과 후의 실제 AI 실행을 나눠 센다.
fn effects(proposals: &[Proposal], segments: &[Segment]) -> Vec<ProposalEffect> {
    let mut list: Vec<ProposalEffect> = proposals
        .iter()
        .filter(|p| p.status == Status::Approved)
        .filter_map(|p| {
            let resolved_ts = p.resolved_ts?;
            let (mut before, mut after) = (Group::default(), Group::default());
            for s in segments.iter().filter(|s| !s.simulated) {
                let group = if s.ts < resolved_ts { &mut before } else { &mut after };
                group.add(&s.group);
            }
            Some(ProposalEffect { id: p.id.clone(), title: p.title.clone(), resolved_ts, before, after })
        })
        .collect();
    list.sort_by_key(|p| std::cmp::Reverse(p.resolved_ts));
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(passed: bool) -> String {
        format!(
            r#"{{"ts":5,"type":"hook.result","stepId":"build","role":"h","phase":"post_edit","result":{{"passed":{passed},"commands":[{{}}]}}}}"#
        )
    }

    fn run_log(provider: &str) -> String {
        [
            format!(r#"{{"ts":1,"type":"run.started","sopId":"s","goal":"g","provider":"{provider}","harness":"project"}}"#),
            r#"{"ts":2,"type":"step.started","stepId":"build","role":"dev","title":"구현"}"#.into(),
            r#"{"ts":3,"type":"engine.call","stepId":"build","role":"dev","engine":"E","durationMs":100,"ok":true,"iteration":1,"promptChars":10,"bytes":5}"#.into(),
            hook(false),
            r#"{"ts":6,"type":"engine.call","stepId":"build","role":"dev","engine":"E","durationMs":300,"ok":false,"error":"timeout"}"#.into(),
            hook(true),
            r#"{"ts":102,"type":"step.completed","stepId":"build","role":"dev"}"#.into(),
            r#"{"ts":103,"type":"step.started","stepId":"ok","role":"human","title":"승인"}"#.into(),
            r#"{"ts":104,"type":"approval.requested","stepId":"ok","role":"human","summary":"s"}"#.into(),
            r#"{"ts":999999,"type":"step.completed","stepId":"ok","role":"human"}"#.into(),
            r#"{"ts":999999,"type":"run.completed"}"#.into(),
        ]
        .join("\n")
    }

    #[test]
    fn counts_first_checks_healing_steps_and_engine_failures_apart_from_simulated_runs() {
        let data = std::env::temp_dir().join(format!("nexus-stats-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        for (id, text) in [("a", run_log("Claude")), ("b", run_log("simulated"))] {
            std::fs::create_dir_all(data.join("runs").join(id)).unwrap();
            std::fs::write(data.join("runs").join(id).join("audit.jsonl"), text).unwrap();
        }
        let d = dashboard(&data);
        let expected =
            Group { runs: 1, sop_runs: 1, completed: 1, first_checks: 1, heal_needed: 1, healed: 1, ..Group::default() };
        assert_eq!((&d.real, &d.simulated), (&expected, &expected));
        assert_eq!(d.steps.len(), 1, "사람 승인과 시뮬레이션 단계는 세지 않는다");
        assert_eq!((d.steps[0].avg_ms, d.steps[0].max_calls), (100, 2));
        let engine = &d.engines[0];
        assert_eq!((engine.calls, engine.failures, engine.avg_ms, engine.avg_prompt_chars), (4, 2, 200, 10));
        assert_eq!(engine.errors["timeout"], 2);
        let _ = std::fs::remove_dir_all(&data);
    }

    fn one_run(lines: &[&str]) -> Dashboard {
        let data = std::env::temp_dir().join(format!("nexus-stats-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(data.join("runs/a")).unwrap();
        std::fs::write(data.join("runs/a/audit.jsonl"), lines.join("\n")).unwrap();
        let d = dashboard(&data);
        let _ = std::fs::remove_dir_all(&data);
        d
    }

    #[test]
    fn steps_of_a_parallel_group_are_counted_each_on_its_own() {
        let d = one_run(&[
            r#"{"ts":1,"type":"run.started","sopId":"s","goal":"g","provider":"Claude","harness":"project"}"#,
            r#"{"ts":10,"type":"step.started","stepId":"review","role":"r","title":"코드 리뷰"}"#,
            r#"{"ts":10,"type":"step.started","stepId":"test-review","role":"t","title":"테스트 리뷰"}"#,
            r#"{"ts":20,"type":"engine.call","stepId":"review","role":"r","engine":"E","durationMs":5,"ok":true}"#,
            r#"{"ts":30,"type":"engine.call","stepId":"test-review","role":"t","engine":"E","durationMs":5,"ok":true}"#,
            r#"{"ts":40,"type":"engine.call","stepId":"review","role":"r","engine":"E","durationMs":5,"ok":true}"#,
            r#"{"ts":50,"type":"step.completed","stepId":"review","role":"r"}"#,
            r#"{"ts":110,"type":"step.completed","stepId":"test-review","role":"t"}"#,
            r#"{"ts":111,"type":"run.completed"}"#,
        ]);
        let stat = |id: &str| d.steps.iter().find(|s| s.step_id == id).map(|s| (s.count, s.avg_ms, s.max_calls));
        assert_eq!(stat("review"), Some((1, 40, 2)));
        assert_eq!(stat("test-review"), Some((1, 100, 1)));
    }

    #[test]
    fn a_completed_run_restored_to_a_checkpoint_is_no_longer_counted_as_completed() {
        let d = one_run(&[
            r#"{"ts":1,"type":"run.started","sopId":"s","goal":"g","provider":"Claude","harness":"project"}"#,
            r#"{"ts":2,"type":"step.started","stepId":"build","role":"dev","title":"구현"}"#,
            r#"{"ts":3,"type":"engine.call","stepId":"build","role":"dev","engine":"E","durationMs":5,"ok":true}"#,
            r#"{"ts":4,"type":"step.completed","stepId":"build","role":"dev"}"#,
            r#"{"ts":5,"type":"run.completed"}"#,
            r#"{"ts":6,"type":"checkpoint.restored","stepId":"build","role":"dev","hash":"h","files":1,"toSeq":2}"#,
        ]);
        assert_eq!((d.real.runs, d.real.completed, d.real.failed), (1, 0, 0));
        assert_eq!(d.engines[0].calls, 1, "되돌린 구간의 엔진 호출도 실제로 한 호출이다");
    }
}
