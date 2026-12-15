//! 도메인 모델과 실행 이벤트 계약.
//! Studio(웹/데스크톱)는 이 JSON 형태만 바라본다.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoleKind {
    Orchestrator,
    Agent,
    Human,
    Harness,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Position {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Role {
    pub id: String,
    pub name: String,
    pub title: String,
    pub kind: RoleKind,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub position: Option<Position>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Handoff {
    pub to: String,
    pub artifact: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Gate {
    /// 사람 승인 대기 (Human-in-the-Loop)
    Approval,
    /// 완료 조건(Exit Criteria) 검사
    Exit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    pub id: String,
    pub role: String,
    pub title: String,
    #[serde(default)]
    pub goal: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    /// 이 단계의 파일 변경을 검증할 harness 역할 id
    #[serde(default)]
    pub verify: Option<String>,
    #[serde(default)]
    pub gate: Option<Gate>,
    /// 이 게이트에서 반려되거나 완료 조건을 못 채웠을 때 되돌아가 다시 할 단계의 id.
    /// 적지 않으면 바로 앞의 작업 단계(게이트가 아닌 단계)로 돌아간다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rework: Option<String>,
    /// 이 단계에서 엔진과 주고받는 최대 횟수. 적지 않으면 기본값(`chat::MAX_ITERATIONS`)을 쓴다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_iterations: Option<u32>,
    #[serde(default)]
    pub handoff: Vec<Handoff>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sop {
    pub id: String,
    pub name: String,
    pub description: String,
    /// 대화형 개발 모드에서 쓰는 SOP. 단계는 그래프의 엣지를 그리는 데만 쓰인다.
    #[serde(default)]
    pub interactive: bool,
    /// Studio 의 목표 칸에 미리 넣어 줄 예시. 사용자가 무엇을 적어야 하는지 보여 준다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub example_goal: Option<String>,
    /// 이 SOP 에 맞는 하네스 프리셋(`templates/harness/<id>.toml`). Studio 가 SOP 를 고를 때 함께 적용한다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_preset: Option<String>,
    pub roles: Vec<Role>,
    pub steps: Vec<Step>,
}

impl Sop {
    pub fn role(&self, id: &str) -> Option<&Role> {
        self.roles.iter().find(|r| r.id == id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// 설계서(TDD 4.2)의 DiagnosticItem 과 같은 필드.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticItem {
    pub file_path: String,
    pub line: u32,
    pub severity: Severity,
    pub message: String,
    pub rule_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookCommandResult {
    pub command: String,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub timed_out: bool,
}

/// 설계서(TDD 4.2)의 HookExecutionResult 와 같은 필드에 실행한 명령 목록을 더했다.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookExecutionResult {
    pub step_id: String,
    pub passed: bool,
    pub duration_ms: u64,
    pub diagnostics: Vec<DiagnosticItem>,
    pub exit_criteria_met: bool,
    pub checkpoint_hash: String,
    pub commands: Vec<HookCommandResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExitItem {
    pub label: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HandoffKind {
    Artifact,
    Verify,
    Feedback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookPhase {
    PostEdit,
    PreExit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum EventBody {
    #[serde(rename = "run.started", rename_all = "camelCase")]
    RunStarted {
        sop_id: String,
        goal: String,
        provider: String,
        harness: String,
        /// 목표에 붙인 자료. 내용은 싣지 않고, 실행 기록 폴더의 `attachments` 에서 이름으로 읽는다.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<crate::attachments::Attachment>,
    },
    #[serde(rename = "step.started", rename_all = "camelCase")]
    StepStarted { step_id: String, role: String, title: String },
    #[serde(rename = "skill.loaded", rename_all = "camelCase")]
    SkillLoaded { step_id: String, role: String, skill: String, tokens: usize },
    #[serde(rename = "agent.message", rename_all = "camelCase")]
    AgentMessage { step_id: String, role: String, text: String },
    #[serde(rename = "tool.command", rename_all = "camelCase")]
    ToolCommand { step_id: String, role: String, command: String, exit_code: Option<i32>, output: String },
    #[serde(rename = "tool.write", rename_all = "camelCase")]
    ToolWrite { step_id: String, role: String, path: String, bytes: usize },
    #[serde(rename = "guardrail.blocked", rename_all = "camelCase")]
    GuardrailBlocked { step_id: String, role: String, rule: String, target: String, detail: String },
    #[serde(rename = "hook.result", rename_all = "camelCase")]
    HookResult { step_id: String, role: String, phase: HookPhase, result: HookExecutionResult },
    #[serde(rename = "selfheal.retry", rename_all = "camelCase")]
    SelfHealRetry { step_id: String, role: String, attempt: u32, max: u32 },
    #[serde(rename = "circuit.open", rename_all = "camelCase")]
    CircuitOpen { step_id: String, role: String, attempts: u32 },
    #[serde(rename = "handoff", rename_all = "camelCase")]
    Handoff { step_id: String, from: String, to: String, artifact: String, kind: HandoffKind },
    #[serde(rename = "approval.requested", rename_all = "camelCase")]
    ApprovalRequested { step_id: String, role: String, summary: String },
    #[serde(rename = "approval.resolved", rename_all = "camelCase")]
    ApprovalResolved {
        step_id: String,
        role: String,
        approved: bool,
        /// 반려한 사람이 적은 사유. 재개하면 재작업 단계의 에이전트에게 전달된다.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    #[serde(rename = "checkpoint.saved", rename_all = "camelCase")]
    CheckpointSaved {
        step_id: String,
        role: String,
        hash: String,
        files: usize,
        /// 사본을 남긴 폴더 이름(`checkpoints/<snapshot>`). 없으면 되돌릴 수 없는 예전 기록이다.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snapshot: Option<String>,
        /// 되돌리기 직전에 자동으로 남긴 사본인지. 되돌린 것을 다시 무를 때 쓴다.
        #[serde(default, skip_serializing_if = "is_false")]
        safety: bool,
    },
    /// 사람의 요청으로 작업 폴더를 `to_seq` 번 이벤트(`checkpoint.saved`)의 상태로 되돌렸다.
    /// `step_id`·`role`·`hash`·`files` 는 그 체크포인트의 것이다. SOP 실행은 그 단계 다음부터 다시 할 수 있다.
    #[serde(rename = "checkpoint.restored", rename_all = "camelCase")]
    CheckpointRestored { step_id: String, role: String, hash: String, files: usize, to_seq: u64 },
    #[serde(rename = "exit.checked", rename_all = "camelCase")]
    ExitChecked { step_id: String, role: String, met: bool, items: Vec<ExitItem> },
    /// 완료 게이트에서 목표의 요구사항(ID 를 붙여 적은 것)마다 판정한 결과.
    /// `required` 는 이 판정이 완료 조건에 들어갔는지(`exit_criteria.require_requirements`)다.
    #[serde(rename = "requirements.checked", rename_all = "camelCase")]
    RequirementsChecked { step_id: String, role: String, required: bool, items: Vec<crate::requirements::RequirementItem> },
    #[serde(rename = "step.completed", rename_all = "camelCase")]
    StepCompleted { step_id: String, role: String },
    #[serde(rename = "chat.user", rename_all = "camelCase")]
    ChatUser {
        step_id: String,
        role: String,
        text: String,
        /// 이 지시에 붙인 자료. 내용은 싣지 않고, 실행 기록 폴더의 `attachments` 에서 이름으로 읽는다.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<crate::attachments::Attachment>,
    },
    #[serde(rename = "tool.read", rename_all = "camelCase")]
    ToolRead { step_id: String, role: String, path: String, bytes: usize },
    /// 에이전트가 작업 폴더에서 `query` 를 찾았다. `path` 는 찾은 범위(비어 있으면 전체), `matches` 는 일치한 줄 수,
    /// `files` 는 일치한 줄이 있는 파일 수다. 찾은 내용은 싣지 않는다.
    #[serde(rename = "tool.search", rename_all = "camelCase")]
    ToolSearch { step_id: String, role: String, query: String, path: String, regex: bool, matches: usize, files: usize },
    /// 엔진 호출을 시작했다. 받는 동안의 바이트 수는 기록하지 않고 `progress` 로만 흘려보낸다.
    #[serde(rename = "engine.started", rename_all = "camelCase")]
    EngineStarted { step_id: String, role: String, engine: String, iteration: u32, max_iterations: u32, prompt_chars: usize },
    #[serde(rename = "engine.call", rename_all = "camelCase")]
    EngineCall {
        step_id: String,
        role: String,
        engine: String,
        duration_ms: u64,
        ok: bool,
        /// 이번 지시(SOP 는 단계)에서 몇 번째 호출인지(1부터). 예전 기록에는 0.
        #[serde(default)]
        iteration: u32,
        /// 보낸 프롬프트의 길이(문자)
        #[serde(default)]
        prompt_chars: usize,
        /// 엔진 CLI 에서 받은 바이트
        #[serde(default)]
        bytes: u64,
        /// 실패했을 때의 종류(`engines::ErrorKind`)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<crate::engines::ErrorKind>,
    },
    #[serde(rename = "memory.saved", rename_all = "camelCase")]
    MemorySaved {
        step_id: String,
        role: String,
        text: String,
        /// 이 메모를 쓰는 범위: 모든 프로젝트 또는 이 저장소
        #[serde(default)]
        scope: crate::memory::Scope,
    },
    #[serde(rename = "turn.failed", rename_all = "camelCase")]
    TurnFailed { step_id: String, role: String, reason: String },
    #[serde(rename = "run.completed")]
    RunCompleted {},
    #[serde(rename = "run.failed")]
    RunFailed { reason: String },
    /// 사용자가 실행을 멈췄다. `step_id` 는 끝내지 못한 단계(재개하면 여기부터 다시 한다).
    #[serde(rename = "run.stopped", rename_all = "camelCase")]
    RunStopped { step_id: String, role: String },
    /// 완료한 SOP 실행을 같은 작업 폴더에서 대화형 개발로 바꿨다. 이 뒤의 기록은 대화다.
    #[serde(rename = "chat.continued", rename_all = "camelCase")]
    ChatContinued { sop_id: String, engine: String },
    /// 멈춘 실행을 `step_id` 단계부터 다시 시작했다.
    #[serde(rename = "run.resumed", rename_all = "camelCase")]
    RunResumed { step_id: String, role: String },
    /// 기존 저장소 `source` 의 커밋 `base` 를 작업 폴더로 꺼냈다. 결과는 `branch` 로 돌려보낸다.
    /// `dirty` 는 원본에 있던 커밋되지 않은 변경 수로, 작업 폴더에는 들어 있지 않다.
    #[serde(rename = "repo.attached", rename_all = "camelCase")]
    RepoAttached { source: String, base: String, base_branch: Option<String>, branch: String, dirty: usize },
    /// 사람의 요청으로 작업 폴더의 변경을 커밋해 원본 저장소의 `branch` 에 올렸다.
    #[serde(rename = "repo.committed", rename_all = "camelCase")]
    /// `secrets` 는 커밋할 변경에 있던 시크릿 경고 가운데 사람이 확인하고 넘어간 수다(없었으면 싣지 않는다).
    RepoCommitted {
        branch: String,
        commit: String,
        files: usize,
        message: String,
        #[serde(default, skip_serializing_if = "is_zero")]
        secrets: usize,
    },
    /// 참조 문서 폴더 `folder` 를 이 실행에 연결했다. `always` 는 매번 싣는 문서, `on_demand` 는 필요할 때 읽는
    /// 문서 수, `demoted` 는 `항상` 폴더에 있지만 한도 때문에 필요 시 참조로 옮긴 문서다. 내용은 싣지 않는다.
    #[serde(rename = "reference.attached", rename_all = "camelCase")]
    ReferenceAttached {
        folder: String,
        always: Vec<String>,
        on_demand: usize,
        demoted: Vec<crate::reference::Demoted>,
        skipped: Vec<crate::reference::Skipped>,
        skipped_more: usize,
    },
    /// 에이전트가 참조 문서 `path` 를 읽었다(문서 폴더 기준 상대 경로). 내용은 싣지 않는다.
    #[serde(rename = "reference.read", rename_all = "camelCase")]
    ReferenceRead { step_id: String, role: String, path: String },
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunEvent {
    pub seq: u64,
    pub ts: u64,
    #[serde(rename = "runId")]
    pub run_id: String,
    #[serde(flatten)]
    pub body: EventBody,
}

/// 진행 중인 엔진 호출의 상태. 화면에만 흘려보내고 감사 로그에는 남기지 않는다(초마다 쌓이지 않게).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub step_id: String,
    pub iteration: u32,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Running,
    Completed,
    Failed,
    /// 사용자가 멈췄거나, 서버가 꺼지면서 끝나지 못했다. 실패와 함께 재개할 수 있다.
    Stopped,
}
