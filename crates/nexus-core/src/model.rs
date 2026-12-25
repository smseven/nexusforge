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

/// 역할이 작업 폴더에 할 수 있는 일. 읽기 전용 역할은 쓰기·부분 수정·명령 실행이 가드레일에서 막힌다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    #[default]
    Write,
    Read,
}

impl Access {
    fn is_write(&self) -> bool {
        *self == Access::Write
    }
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
    /// `read` 이면 이 역할의 단계는 파일을 바꾸거나 명령을 실행할 수 없다. 적지 않으면 `write`.
    /// 기본값은 싣지 않는다: 이 필드가 생기기 전에 남긴 실행 설정 스냅샷의 해시가 그대로 맞아야 한다.
    #[serde(default, skip_serializing_if = "Access::is_write")]
    pub access: Access,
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
    /// 읽기 전용 리뷰어가 P1~P5 로 지적한다. P1 이 있으면 재작업 단계로 돌아간다(`max_rounds` 번까지).
    /// 리뷰는 실행을 막을 수만 있고 통과시키는 근거는 되지 않는다. 완료는 여전히 완료 게이트가 판정한다.
    Review,
}

/// 리뷰 게이트가 P1 때문에 재작업으로 돌려보내는 최대 횟수(단계에 `max_rounds` 를 적지 않았을 때)
pub const DEFAULT_REVIEW_ROUNDS: u32 = 2;

/// 단계를 실행할 조건. 하네스가 결정론적으로 판정한다(모델의 판단을 쓰지 않는다).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct When {
    /// 이 실행에서 바뀐 파일(저장소를 연결했으면 가져온 커밋과 다른 파일, 빈 폴더면 모든 파일) 가운데 하나라도
    /// 이 패턴에 맞으면 실행한다. `*` 는 경로 한 마디 안의 아무 글자, `**` 는 여러 마디를 뜻한다.
    #[serde(default)]
    pub changed: Vec<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// 승인자가 볼 정적 HTML 시안. 내용은 이벤트에 싣지 않고 기존 파일 조회 경로로 읽는다.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesignPreview {
    pub title: String,
    pub path: String,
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
    /// 승인 화면에 표시할 시안. 경로와 이름은 SOP 파일에서 정한다.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub design_previews: Vec<DesignPreview>,
    /// 이 게이트에서 반려되거나 완료 조건을 못 채웠을 때 되돌아가 다시 할 단계의 id.
    /// 적지 않으면 바로 앞의 작업 단계(게이트가 아닌 단계)로 돌아간다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rework: Option<String>,
    /// 이 단계에서 엔진과 주고받는 최대 횟수. 적지 않으면 기본값(`chat::MAX_ITERATIONS`)을 쓴다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_iterations: Option<u32>,
    #[serde(default)]
    pub handoff: Vec<Handoff>,
    // 아래 필드는 기본값이면 싣지 않는다: 이 필드가 생기기 전에 남긴 실행 설정 스냅샷의 해시가 그대로 맞아야 한다.
    /// 사람이 실행을 시작할 때 뺄 수 있는 단계. 게이트는 뺄 수 없다.
    #[serde(default, skip_serializing_if = "is_false")]
    pub optional: bool,
    /// 이 조건에 맞을 때만 실행한다. 맞지 않으면 건너뛴다(`step.skipped`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<When>,
    /// 같은 이름을 적은 이웃 단계들을 함께(동시에) 실행한다. 읽기 전용 단계끼리만 묶을 수 있다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<String>,
    /// 리뷰 게이트가 P1 때문에 재작업으로 돌려보내는 최대 횟수. 적지 않으면 `DEFAULT_REVIEW_ROUNDS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rounds: Option<u32>,
}

impl Step {
    pub fn review_rounds(&self) -> u32 {
        self.max_rounds.unwrap_or(DEFAULT_REVIEW_ROUNDS)
    }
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
    /// 사람이 실행을 시작할 때 뺀 단계(`optional` 인 단계만). 서버가 실행마다 채워 실행 설정 스냅샷에 고정한다.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip: Vec<String>,
}

impl Sop {
    pub fn role(&self, id: &str) -> Option<&Role> {
        self.roles.iter().find(|r| r.id == id)
    }

    /// 이 단계가 작업 폴더를 바꿀 수 없는지: 역할이 읽기 전용이거나 리뷰 게이트다.
    pub fn read_only(&self, step: &Step) -> bool {
        step.gate == Some(Gate::Review) || self.role(&step.role).is_some_and(|r| r.access == Access::Read)
    }
}

/// 리뷰 지적의 심각도. P1 만 실행을 막는다(재작업). P2~P5 는 기록해 사람이 커밋 전에 본다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Priority {
    #[serde(alias = "p1")]
    P1,
    #[serde(alias = "p2")]
    P2,
    #[serde(alias = "p3")]
    P3,
    #[serde(alias = "p4")]
    P4,
    #[serde(alias = "p5")]
    P5,
}

/// 리뷰어가 남긴 지적 하나. 에이전트의 말이므로 완료 판정의 근거로는 쓰지 않는다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub priority: Priority,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    pub message: String,
    /// 근거가 된 규칙(스킬·저장소 지침의 항목 이름 등)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
}

/// 실행을 시작할 때 읽어 둔 저장소 지침 파일 하나. 내용은 기록에 싣지 않는다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionFile {
    pub path: String,
    pub chars: usize,
    pub truncated: bool,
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

/// 원격(MCP)으로 일을 요청한 계정. 로컬 Studio 에서 한 일에는 없다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Actor {
    pub account_id: String,
    pub name: String,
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
        /// 원격으로 시작한 계정. 로컬(Studio)에서 시작했으면 없고, 싣지 않는다.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        requested_by: Option<Actor>,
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
    ApprovalRequested {
        step_id: String,
        role: String,
        summary: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        design_previews: Vec<DesignPreview>,
    },
    #[serde(rename = "approval.resolved", rename_all = "camelCase")]
    ApprovalResolved {
        step_id: String,
        role: String,
        approved: bool,
        /// 반려한 사람이 적은 사유. 재개하면 재작업 단계의 에이전트에게 전달된다.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// 원격으로 요청한 계정. 로컬(Studio)에서 한 일이면 없고, 싣지 않는다.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<Actor>,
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
        /// 원격으로 요청한 계정. 로컬(Studio)에서 한 일이면 없고, 싣지 않는다.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<Actor>,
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
        /// 엔진 CLI 가 이번 호출에서 실제로 쓴 모델(CLI 출력에 적혀 있을 때). 모델을 고르지 않았으면 CLI 의 기본 모델이다.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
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
    RunResumed {
        step_id: String,
        role: String,
        /// 원격으로 요청한 계정. 로컬(Studio)에서 한 일이면 없고, 싣지 않는다.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<Actor>,
    },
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
        /// 원격으로 요청한 계정. 로컬(Studio)에서 한 일이면 없고, 싣지 않는다.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<Actor>,
    },
    /// 사람의 요청으로 결과 브랜치 `branch` 를 원격 저장소 `remote` 로 올렸다. `commit` 은 올린 커밋이다.
    #[serde(rename = "repo.pushed", rename_all = "camelCase")]
    RepoPushed {
        remote: String,
        branch: String,
        commit: String,
        /// 원격으로 요청한 계정. 로컬(Studio)에서 한 일이면 없고, 싣지 않는다.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<Actor>,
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
    /// 단계를 실행하지 않고 건너뛰었다. 바로 뒤에 `step.completed` 가 따른다.
    /// `reason` 은 `excluded`(사람이 시작할 때 뺐다) 또는 `condition`(`when` 조건에 맞지 않았다).
    #[serde(rename = "step.skipped", rename_all = "camelCase")]
    StepSkipped { step_id: String, role: String, reason: String, detail: String },
    /// 리뷰 게이트의 결과. `blocking` 은 P1 지적 수, `round` 는 이번이 몇 번째 리뷰인지(1부터).
    #[serde(rename = "review.checked", rename_all = "camelCase")]
    ReviewChecked { step_id: String, role: String, findings: Vec<Finding>, blocking: usize, round: u32, max_rounds: u32 },
    /// 게이트 `from` 의 판정 때문에 실행이 `step_id` 단계로 돌아가 다시 한다(사람의 재개 없이).
    #[serde(rename = "rework.started", rename_all = "camelCase")]
    ReworkStarted { step_id: String, role: String, from: String, round: u32 },
    /// 실행을 시작할 때 작업 폴더의 저장소 지침(AGENTS.md, CLAUDE.md)을 읽어 두었다. 이 실행 동안은 이 내용이 쓰인다.
    /// 내용은 싣지 않는다.
    #[serde(rename = "instructions.loaded", rename_all = "camelCase")]
    InstructionsLoaded { step_id: String, role: String, files: Vec<InstructionFile> },
    /// 에이전트가 스킬의 참조 파일(`skills/<스킬>/references/<file>`)을 읽었다. 내용은 싣지 않는다.
    #[serde(rename = "skill.read", rename_all = "camelCase")]
    SkillRead { step_id: String, role: String, skill: String, file: String },
}

/// `step.skipped` 의 `reason`
pub const SKIP_EXCLUDED: &str = "excluded";
pub const SKIP_CONDITION: &str = "condition";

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
    /// 엔진이 지금 적고 있는 행동(종류와 대상만, 내용은 없다). 조각으로 답하는 엔진에서만 있다.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drafting: Option<crate::drafting::Drafting>,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn json(body: EventBody) -> String {
        serde_json::to_string(&body).unwrap()
    }

    #[test]
    fn events_without_actors_serialize_as_before() {
        let started = EventBody::RunStarted { sop_id: "s".into(), goal: "g".into(), provider: "p".into(), harness: "h".into(), attachments: Vec::new(), requested_by: None };
        assert_eq!(json(started), r#"{"type":"run.started","sopId":"s","goal":"g","provider":"p","harness":"h"}"#);
        let resolved = EventBody::ApprovalResolved { step_id: "a".into(), role: "human".into(), approved: true, reason: None, by: None };
        assert_eq!(json(resolved), r#"{"type":"approval.resolved","stepId":"a","role":"human","approved":true}"#);
        let user = EventBody::ChatUser { step_id: "t1".into(), role: "human".into(), text: "x".into(), attachments: Vec::new(), by: None };
        assert_eq!(json(user), r#"{"type":"chat.user","stepId":"t1","role":"human","text":"x"}"#);
        let resumed = EventBody::RunResumed { step_id: "b".into(), role: "dev".into(), by: None };
        assert_eq!(json(resumed), r#"{"type":"run.resumed","stepId":"b","role":"dev"}"#);
        let committed = EventBody::RepoCommitted { branch: "nexus/1".into(), commit: "c".into(), files: 1, message: "m".into(), secrets: 0, by: None };
        let text = json(committed);
        assert_eq!(text, r#"{"type":"repo.committed","branch":"nexus/1","commit":"c","files":1,"message":"m"}"#);
        assert!(!text.contains("\"by\""));
        let pushed = EventBody::RepoPushed { remote: "origin".into(), branch: "nexus/1".into(), commit: "c".into(), by: None };
        assert_eq!(json(pushed), r#"{"type":"repo.pushed","remote":"origin","branch":"nexus/1","commit":"c"}"#);
        // 예전 기록(키가 없는 것)도 그대로 읽힌다.
        let old: EventBody = serde_json::from_str(r#"{"type":"run.resumed","stepId":"b","role":"dev"}"#).unwrap();
        assert!(matches!(old, EventBody::RunResumed { by: None, .. }));
    }

    #[test]
    fn actor_round_trips_in_camel_case() {
        let actor = Actor { account_id: "acc-1".into(), name: "홍길동".into() };
        let value = serde_json::to_value(&actor).unwrap();
        assert_eq!(value, serde_json::json!({ "accountId": "acc-1", "name": "홍길동" }));
        assert_eq!(serde_json::from_value::<Actor>(value).unwrap(), actor);

        let started = EventBody::RunStarted { sop_id: "s".into(), goal: "g".into(), provider: "p".into(), harness: "h".into(), attachments: Vec::new(), requested_by: Some(actor.clone()) };
        let value = serde_json::to_value(&started).unwrap();
        assert_eq!(value["requestedBy"]["accountId"], "acc-1");
        let back: EventBody = serde_json::from_value(value).unwrap();
        assert!(matches!(back, EventBody::RunStarted { requested_by: Some(a), .. } if a == actor));

        let resolved = EventBody::ApprovalResolved { step_id: "a".into(), role: "human".into(), approved: false, reason: None, by: Some(actor.clone()) };
        let value = serde_json::to_value(&resolved).unwrap();
        assert_eq!(value["by"], serde_json::json!({ "accountId": "acc-1", "name": "홍길동" }));
    }
}
