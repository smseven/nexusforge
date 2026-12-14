//! 에이전트 제공자. 엔진은 이 트레이트만 알기 때문에 대본 기반 시뮬레이션을
//! 실제 LLM 제공자로 바꿔도 하네스와 Studio 는 그대로다.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;

use crate::model::{DiagnosticItem, Finding, Role, Sop, Step};
use crate::skills::Skill;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentAction {
    Say(String),
    Run(String),
    Write { path: String, content: String },
    /// 리뷰 게이트에서 남기는 지적. 리뷰 게이트가 아닌 단계에서는 무시된다.
    Finding(Finding),
}

pub struct StepContext<'a> {
    pub sop: &'a Sop,
    pub step: &'a Step,
    pub role: &'a Role,
    pub goal: &'a str,
    /// 이 단계에 동적으로 로드된 스킬 본문
    pub skills: &'a [Skill],
    /// 1부터. 훅 검증에 실패하면 올라간다.
    pub attempt: u32,
    /// 직전 시도에서 하네스가 돌려준 진단
    pub feedback: &'a [DiagnosticItem],
    /// 이 실행에서 이 단계를 몇 번째로 하는지(1부터). 게이트의 재작업으로 다시 하면 올라간다.
    pub visit: u32,
}

#[async_trait]
pub trait AgentProvider: Send + Sync {
    fn name(&self) -> &str;
    fn model(&self) -> Option<Arc<dyn crate::engines::ChatModel>> { None }
    /// 한 번의 시도에서 에이전트가 하려는 행동 목록. 실행 여부는 하네스가 결정한다.
    async fn act(&self, ctx: &StepContext<'_>) -> Result<Vec<AgentAction>>;
}

/// 실제 CLI 모델. 행동 실행은 대화형 개발과 같은 하네스 루프가 담당한다.
pub struct LlmProvider(pub Arc<dyn crate::engines::ChatModel>);

#[async_trait]
impl AgentProvider for LlmProvider {
    fn name(&self) -> &str { self.0.name() }
    fn model(&self) -> Option<Arc<dyn crate::engines::ChatModel>> { Some(self.0.clone()) }
    async fn act(&self, _: &StepContext<'_>) -> Result<Vec<AgentAction>> {
        anyhow::bail!("실제 AI는 하네스 대화 루프를 통해 실행해야 합니다")
    }
}

#[derive(Deserialize)]
struct RawWrite {
    path: String,
    content: String,
}

#[derive(Deserialize)]
struct RawAction {
    #[serde(default)]
    say: Option<String>,
    #[serde(default)]
    run: Option<String>,
    #[serde(default)]
    write: Option<RawWrite>,
    #[serde(default)]
    finding: Option<Finding>,
}

#[derive(Deserialize)]
struct RawStep {
    attempts: Vec<Vec<RawAction>>,
    /// 재작업으로 이 단계를 다시 할 때의 대본. 두 번째 방문은 첫 항목, 그 뒤는 다음 항목(모자라면 마지막 항목)을 쓴다.
    #[serde(default)]
    revisits: Vec<Vec<Vec<RawAction>>>,
}

#[derive(Deserialize)]
struct Script {
    #[serde(default)]
    steps: HashMap<String, RawStep>,
}

/// `sops/<sop id>.sim.yaml` 대본을 그대로 연기하는 제공자. LLM 을 호출하지 않는다.
pub struct SimulatedProvider {
    root: PathBuf,
}

impl SimulatedProvider {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}

#[async_trait]
impl AgentProvider for SimulatedProvider {
    fn name(&self) -> &str {
        "simulated"
    }

    async fn act(&self, ctx: &StepContext<'_>) -> Result<Vec<AgentAction>> {
        let path = self.root.join("sops").join(format!("{}.sim.yaml", ctx.sop.id));
        let script: Script = match std::fs::read_to_string(&path) {
            Ok(text) => serde_yaml_ng::from_str(&text)?,
            Err(_) => Script { steps: HashMap::new() },
        };
        let Some(step) = script.steps.get(&ctx.step.id).filter(|s| !s.attempts.is_empty()) else {
            return Ok(vec![AgentAction::Say(format!("'{}' 단계를 수행했습니다. (대본 없음)", ctx.step.title))]);
        };
        let attempts = match ctx.visit {
            0 | 1 => &step.attempts,
            n if !step.revisits.is_empty() => &step.revisits[(n as usize - 2).min(step.revisits.len() - 1)],
            _ => &step.attempts,
        };
        let attempts = if attempts.is_empty() { &step.attempts } else { attempts };
        let index = (ctx.attempt as usize - 1).min(attempts.len() - 1);
        let fill = |s: &str| s.replace("{goal}", ctx.goal);
        let mut actions = Vec::new();
        for raw in &attempts[index] {
            if let Some(text) = &raw.say {
                actions.push(AgentAction::Say(fill(text)));
            }
            if let Some(command) = &raw.run {
                actions.push(AgentAction::Run(command.clone()));
            }
            if let Some(w) = &raw.write {
                actions.push(AgentAction::Write { path: w.path.clone(), content: w.content.clone() });
            }
            if let Some(f) = &raw.finding {
                actions.push(AgentAction::Finding(f.clone()));
            }
        }
        Ok(actions)
    }
}
