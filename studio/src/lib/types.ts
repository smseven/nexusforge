// Rust 코어(nexus-core::model)가 내보내는 JSON 계약.

export type RoleKind = 'orchestrator' | 'agent' | 'human' | 'harness';

export interface Role {
  id: string;
  name: string;
  title: string;
  kind: RoleKind;
  description?: string | null;
  position?: { x: number; y: number } | null;
  /** read 면 이 역할의 단계는 파일을 바꾸거나 명령을 실행할 수 없다(하네스가 막는다). 없으면 write */
  access?: 'read' | 'write';
}

export interface DesignPreview {
  title: string;
  path: string;
}

export interface Step {
  id: string;
  role: string;
  title: string;
  goal?: string | null;
  skills: string[];
  verify?: string | null;
  gate?: 'approval' | 'exit' | 'review' | null;
  design_previews?: DesignPreview[];
  /** 게이트에서 반려·미달(리뷰는 P1)이면 되돌아가 다시 할 단계 id. 없으면 바로 앞의 작업 단계 */
  rework?: string | null;
  /** 이 단계에서 엔진과 주고받는 최대 횟수. 없으면 기본값(12) */
  max_iterations?: number | null;
  handoff: { to: string; artifact: string }[];
  /** 사람이 실행을 시작할 때 뺄 수 있는 단계 */
  optional?: boolean;
  /** 이 조건에 맞을 때만 실행한다: 이 실행에서 바뀐 파일 가운데 패턴에 맞는 것이 있을 때 */
  when?: { changed: string[] } | null;
  /** 같은 이름의 이웃 단계와 함께 도는 묶음 */
  parallel?: string | null;
  /** 리뷰 게이트가 P1 때문에 재작업으로 돌려보내는 최대 횟수(없으면 2) */
  max_rounds?: number | null;
}

export interface Sop {
  id: string;
  name: string;
  description: string;
  interactive?: boolean;
  /** 목표 칸에 미리 넣어 줄 예시 (`sops/<id>.yaml` 의 `example_goal`) */
  example_goal?: string;
  /** 이 SOP 에 맞는 하네스 프리셋 id. 고르면 Studio 가 함께 적용한다. */
  harness_preset?: string;
  roles: Role[];
  steps: Step[];
  /** 이 실행에서 사람이 뺀 단계(실행 설정 스냅샷에만 있다) */
  skip?: string[];
}

export interface SkillMeta {
  name: string;
  description: string;
  stack?: string | null;
  tokens: number;
  /** 스킬의 참조 파일(`references/`) 이름 */
  files?: string[];
}

/** 리뷰 지적의 심각도. P1 만 실행을 막는다. */
export type Priority = 'P1' | 'P2' | 'P3' | 'P4' | 'P5';

/** 리뷰어가 남긴 지적 하나(에이전트의 말이므로 완료의 근거가 아니다) */
export interface Finding {
  priority: Priority;
  path?: string | null;
  line?: number | null;
  message: string;
  rule?: string | null;
}

/** 실행을 시작할 때 읽어 둔 저장소 지침 파일(내용은 기록에 없다) */
export interface InstructionFile {
  path: string;
  chars: number;
  truncated: boolean;
}

export interface HarnessConfig {
  sandbox: {
    runtime: 'host' | 'docker';
    image: string;
    network: string;
    memory_mb: number;
    cpus: number;
    timeout_ms: number;
    allowed_commands: string[];
    /** 이미지에 미리 받아 둬 네트워크 없이 쓸 수 있는 패키지 */
    packages?: string[];
  };
  guardrails: { blocked_commands: string[]; blocked_paths: string[]; scan_secrets: boolean };
  hooks: { pre_exit: string[]; post_edit: Record<string, string[]> };
  exit_criteria: {
    require_hooks_pass: boolean;
    min_test_coverage?: number | null;
    coverage_regex: string;
    max_self_heal_retries: number;
    /** 목표의 요구사항(ID)마다 그 ID 를 단 테스트가 통과해야 완료로 본다. 꺼져 있으면 서버가 이 값을 보내지 않는다. */
    require_requirements?: boolean;
  };
  /** 대화형 개발의 설정. 기본값(지시 하나에 12번)이면 서버가 싣지 않는다. */
  chat?: { max_iterations: number };
  /** 미리보기 서버. 없으면 미리보기를 쓸 수 없다. */
  preview?: { command: string; path: string; network: string; ready_timeout_ms: number } | null;
}

/** 미리보기 서버 상태. 사람이 시작하기 전이면 null. */
export interface PreviewStatus {
  state: 'starting' | 'ready' | 'exited' | 'failed' | 'stopped';
  url: string;
  port: number;
  exitCode: number | null;
  message: string | null;
  /** 서버 출력의 끝부분 */
  log: string;
}

export interface PreviewInfo {
  /** 실행의 하네스에 미리보기 명령이 있는지 */
  configured: boolean;
  command: string | null;
  runtime: 'host' | 'docker' | null;
  status: PreviewStatus | null;
}

export interface HarnessPreset {
  id: string;
  name: string;
  description: string;
  stack?: string | null;
  config: HarnessConfig;
  source: string;
}

export interface MemoryEntry {
  id: string;
  ts: number;
  text: string;
  session: string;
  /** global: 모든 프로젝트, repo: 이 저장소에서만 */
  scope: 'global' | 'repo';
}

export interface InsightStats {
  runs: number;
  events: number;
  blocked: { rule: string; target: string; count: number }[];
  hookFailures: { file: string; message: string; count: number }[];
  selfHeals: number;
  circuitOpens: number;
  turnFailures: number;
}

export type ProposalChange =
  | { kind: 'skill'; name: string; description: string; body: string }
  | { kind: 'harness'; list: 'allowed_commands' | 'blocked_commands' | 'blocked_paths'; value: string };

export interface Proposal {
  id: string;
  createdTs: number;
  title: string;
  reason: string;
  change: ProposalChange;
  /** knowledge: 스킬 추가, tighten: 통제 강화, loosen: 통제 완화 */
  effect: 'knowledge' | 'tighten' | 'loosen';
  status: 'pending' | 'approved' | 'rejected';
  engine: string;
  resolvedTs?: number | null;
}

export interface SandboxStatus {
  runtime: 'host' | 'docker';
  image: string;
  network: string;
  ready: boolean;
  problem?: 'daemon' | 'image' | null;
  detail: string;
  /** 이 이미지를 만들 수 있는 정의(templates/images). 공개 이미지면 없다. */
  definition?: { id: string; name: string; description: string } | null;
  /** 이 PC 의 이미지가 지금의 정의와 다른 내용으로 만들어졌는지 */
  outdated?: boolean;
  /** 진행 중이거나 끝난 이미지 만들기 */
  build?: { state: 'running' | 'done' | 'failed'; log: string[]; error?: string | null } | null;
}

export interface EngineInfo {
  id: string;
  name: string;
  description?: string | null;
  loginHint?: string | null;
  /** CLI 가 설치돼 있는지. 로그인 여부는 호출해 봐야 안다. */
  available: boolean;
  /** 글과 함께 받는 자료 종류(image, pdf). 비어 있으면 글만 받는다. */
  attachments: string[];
  /** 고를 수 있는 모델. 고르지 않으면 CLI 의 기본 모델을 쓴다. */
  models: EngineModel[];
  /** 모델을 고르는 옵션이 있어 모델을 추가할 수 있는지 */
  modelArg: boolean;
}

export interface EngineModel {
  id: string;
  name: string;
  description?: string | null;
}

export interface WorkspaceFile {
  path: string;
  bytes: number;
}

/** 프로젝트 브리프의 항목. 순서대로 조립해 실행에 넘긴다. */
export type BriefField = 'prd' | 'stack' | 'architecture' | 'convention';

/** `templates/brief/<종류>/*.md` 에서 읽은 초안 템플릿 */
export interface BriefTemplate {
  id: string;
  kind: 'industry' | 'architecture' | 'language';
  name: string;
  description: string;
  /** 한 줄 요약 칸에 넣어 줄 예시 */
  summary?: string | null;
  /** 함께 적용하면 맞는 하네스 프리셋 id */
  harness?: string | null;
  sections: Record<BriefField, string>;
}

/** 대화에 붙인 자료 하나. 내용은 `api.attachmentUrl` 로 읽는다. */
export interface AttachmentInfo {
  /** 서버가 보관한 이름 */
  name: string;
  kind: 'image' | 'pdf' | 'text';
  mediaType: string;
  bytes: number;
}

/** 폴더 고르는 창에 보여 줄 폴더 하나 */
export interface FolderEntry {
  name: string;
  path: string;
  /** git 저장소의 최상위인지 */
  repo: boolean;
}

/** 이 PC 의 한 폴더를 둘러본 결과. 파일은 들어 있지 않다. */
export interface FolderListing {
  path: string;
  parent?: string | null;
  repo: boolean;
  dirs: FolderEntry[];
  truncated: boolean;
  /** 드라이브(또는 `/`) */
  roots: FolderEntry[];
  home?: string | null;
}

/** 지난 실행 목록의 한 줄. 감사 로그에서 만든 요약이다. */
export interface RunSummary {
  id: string;
  kind: 'sop' | 'chat';
  sopId?: string | null;
  /** SOP 는 목표의 첫 줄, 대화는 첫 지시의 첫 줄 */
  title: string;
  goal?: string | null;
  /** SOP 실행의 에이전트: "simulated" 또는 엔진 이름 */
  provider?: string | null;
  startedTs: number;
  lastTs: number;
  /** 기록에 남은 마지막 상태. running 인데 live 가 아니면 끝나지 않은 채 남은 실행이다. */
  status: 'running' | 'completed' | 'failed' | 'stopped' | 'idle';
  events: number;
  turns: number;
  repo?: { source: string; branch: string } | null;
  commits: number;
  workspace: string;
  /** 사람이 고정한 실행. 고정을 풀기 전에는 지울 수 없다. */
  pinned: boolean;
  /** 원격으로 시작한 실행이면 그 계정(실행 설정 스냅샷의 기록). 로컬에서 시작했으면 없다. */
  requestedBy?: Actor;
  /**
   * 이어서 쓸 수 있는지: 서버가 아직 기억하고 있거나, 실행 설정 스냅샷으로 다시 만들 수 있다.
   * 아니면 읽기 전용으로 열린다.
   */
  live: boolean;
}

/** 실행을 시작할 때 고정한 설정(실행 기록 폴더의 `run.json`). 서버를 다시 시작해도 이 설정으로 이어 간다. */
export interface RunConfig {
  /** 설정 내용의 해시. 그 실행에 적용한 설정의 버전 식별자다. */
  hash: string;
  kind: 'sop' | 'chat';
  /** 엔진 id. 시뮬레이션 에이전트면 null */
  engine: string | null;
  model: string | null;
  /** "project"(harness.toml) 또는 "generated"(하네스 생성기 결과) */
  harnessName: string;
  /** 실제로 적용한 하네스 규칙 */
  harness: HarnessConfig;
  sopId: string;
}

/** 실행에 연결한 기존 저장소 */
export interface RepoLink {
  /** 원본 저장소의 최상위 폴더 */
  source: string;
  /** 가져온 시점의 커밋 */
  base: string;
  baseBranch?: string | null;
  /** 결과를 돌려보낼 브랜치 */
  branch: string;
  /** 가져올 때 원본에 있던 커밋되지 않은 변경 수. 작업 폴더에는 들어 있지 않다. */
  dirty: number;
}

export interface ChangedFile {
  path: string;
  /** A(추가), M(수정), D(삭제), T(종류 변경) */
  status: string;
}

export interface RepoChanges {
  repo: RepoLink;
  /** 에이전트가 아직 일하는 중이면 커밋할 수 없다 */
  busy: boolean;
  changes: {
    files: ChangedFile[];
    diff: string;
    truncated: boolean;
    /** 확인한 내용의 식별자. 커밋을 요청할 때 그대로 돌려보낸다. */
    tree: string;
    head: string;
    committed: boolean;
    /** 커밋할 변경에서 새로 들어온 줄 가운데 시크릿으로 보이는 곳(앞에서 50개까지). 값은 싣지 않는다. */
    secrets: SecretFinding[];
    secretsTotal: number;
  };
}

/** 커밋할 변경에서 시크릿으로 보이는 한 줄 */
export interface SecretFinding {
  path: string;
  /** 바뀐 뒤 파일에서의 줄 번호 */
  line: number;
  /** 걸린 패턴: aws_access_key, api_key, private_key, hardcoded_secret */
  kind: string;
}

export interface Committed {
  branch: string;
  commit: string;
  files: number;
  /** 사람이 확인하고 넘어간 시크릿 경고 수 */
  secrets: number;
}

export interface Bootstrap {
  version: string;
  /** 데스크톱 앱이면 OS 알림은 앱이 띄운다 */
  desktop?: boolean;
  engines: EngineInfo[];
  provider: string;
  sops: Sop[];
  skills: SkillMeta[];
  harness: HarnessConfig;
  harnessPresets: HarnessPreset[];
  briefTemplates: BriefTemplate[];
  /** 원격 접속(remote.toml)이 켜졌는지. 켜졌으면 MCP 주소, 켜지 못했으면 그 이유 */
  remote?: { enabled: boolean; mcpUrl?: string; error?: string | null };
}

/** 원격 접속 팀원(authgate 계정). 비밀번호 해시와 TOTP 비밀키는 서버가 내주지 않는다. */
export interface RemoteAccount {
  id: string;
  name: string;
  email: string;
  role: RemoteRole;
  disabled: boolean;
  hasTotp: boolean;
  /** 다음 로그인에서 임시 비밀번호를 바꿔야 한다 */
  mustChangePassword: boolean;
  lastLoginTs: number | null;
}

export type RemoteRole = 'member' | 'viewer';

/** 팀원의 MCP 클라이언트 연결(갱신할 수 있는 토큰 묶음) */
export interface RemoteGrant {
  id: string;
  accountId: string;
  /** 클라이언트가 등록할 때 적은 이름(확인되지 않은 이름) */
  clientName: string;
  scopes: string[];
  createdTs: number;
  lastUsedTs: number;
}

/** remote.toml 의 프로젝트. 이 PC 의 Studio 에만 경로를 보여 준다. */
export interface RemoteProject {
  id: string;
  name: string;
  repoPath: string;
  preset: string | null;
  pushRemote: string | null;
}

export interface RemoteOverview {
  enabled: boolean;
  publicUrl?: string;
  mcpUrl?: string;
  /** 켜지 못한 이유, 또는 remote.toml 을 다시 읽지 못한 이유 */
  error?: string | null;
  /** 꺼져 있을 때 보여 줄 remote.toml 예시 */
  example?: string;
  accounts: RemoteAccount[];
  grants: RemoteGrant[];
  projects: RemoteProject[];
}

export interface Generated {
  config: HarnessConfig;
  toml: string;
  notes: string[];
}

export interface DiagnosticItem {
  file_path: string;
  line: number;
  severity: 'error' | 'warning';
  message: string;
  rule_id?: string | null;
}

export interface HookExecutionResult {
  step_id: string;
  passed: boolean;
  duration_ms: number;
  diagnostics: DiagnosticItem[];
  exit_criteria_met: boolean;
  checkpoint_hash: string;
  commands: { command: string; exit_code: number | null; duration_ms: number; timed_out: boolean }[];
}

export interface ExitItem {
  label: string;
  ok: boolean;
  detail: string;
}

export type HandoffKind = 'artifact' | 'verify' | 'feedback';

/** 원격(MCP)으로 일을 요청한 계정. 로컬 Studio 에서 한 일에는 없다. */
export interface Actor {
  accountId: string;
  name: string;
}

export type RunEventBody =
  | { type: 'run.started'; sopId: string; goal: string; provider: string; harness: string; attachments?: AttachmentInfo[]; requestedBy?: Actor }
  | { type: 'step.started'; stepId: string; role: string; title: string }
  | { type: 'skill.loaded'; stepId: string; role: string; skill: string; tokens: number }
  | { type: 'agent.message'; stepId: string; role: string; text: string }
  | { type: 'tool.command'; stepId: string; role: string; command: string; exitCode: number | null; output: string }
  | { type: 'tool.write'; stepId: string; role: string; path: string; bytes: number }
  | { type: 'guardrail.blocked'; stepId: string; role: string; rule: string; target: string; detail: string }
  | { type: 'hook.result'; stepId: string; role: string; phase: 'post_edit' | 'pre_exit'; result: HookExecutionResult }
  | { type: 'selfheal.retry'; stepId: string; role: string; attempt: number; max: number }
  | { type: 'circuit.open'; stepId: string; role: string; attempts: number }
  | { type: 'handoff'; stepId: string; from: string; to: string; artifact: string; kind: HandoffKind }
  | { type: 'approval.requested'; stepId: string; role: string; summary: string; designPreviews?: DesignPreview[] }
  | { type: 'approval.resolved'; stepId: string; role: string; approved: boolean; reason?: string | null; by?: Actor }
  | { type: 'checkpoint.saved'; stepId: string; role: string; hash: string; files: number; snapshot?: string | null; safety?: boolean }
  | { type: 'checkpoint.restored'; stepId: string; role: string; hash: string; files: number; toSeq: number }
  | { type: 'chat.continued'; sopId: string; engine: string }
  | { type: 'engine.started'; stepId: string; role: string; engine: string; iteration: number; maxIterations: number; promptChars: number }
  | { type: 'exit.checked'; stepId: string; role: string; met: boolean; items: ExitItem[] }
  | { type: 'requirements.checked'; stepId: string; role: string; required: boolean; items: RequirementItem[] }
  | { type: 'step.completed'; stepId: string; role: string }
  | { type: 'chat.user'; stepId: string; role: string; text: string; attachments?: AttachmentInfo[]; by?: Actor }
  | { type: 'tool.read'; stepId: string; role: string; path: string; bytes: number }
  | { type: 'tool.search'; stepId: string; role: string; query: string; path: string; regex: boolean; matches: number; files: number }
  | {
      type: 'engine.call';
      stepId: string;
      role: string;
      engine: string;
      durationMs: number;
      ok: boolean;
      iteration?: number;
      promptChars?: number;
      bytes?: number;
      error?: EngineErrorKind | null;
      /** 엔진 CLI 가 이 호출에서 실제로 쓴 모델(CLI 출력에 적혀 있을 때). 모델을 고르지 않았으면 CLI 의 기본 모델 */
      model?: string | null;
    }
  | { type: 'memory.saved'; stepId: string; role: string; text: string; scope?: 'global' | 'repo' }
  | { type: 'turn.failed'; stepId: string; role: string; reason: string }
  | { type: 'run.completed' }
  | { type: 'run.failed'; reason: string }
  | { type: 'run.stopped'; stepId: string; role: string }
  | { type: 'run.resumed'; stepId: string; role: string; by?: Actor }
  | { type: 'repo.attached'; source: string; base: string; baseBranch?: string | null; branch: string; dirty: number }
  | {
      type: 'reference.attached';
      folder: string;
      always: string[];
      onDemand: number;
      demoted: ReferenceDemoted[];
      skipped: ReferenceSkipped[];
      skippedMore: number;
    }
  | { type: 'reference.read'; stepId: string; role: string; path: string }
  | { type: 'step.skipped'; stepId: string; role: string; reason: 'excluded' | 'condition'; detail: string }
  | { type: 'review.checked'; stepId: string; role: string; findings: Finding[]; blocking: number; round: number; maxRounds: number }
  | { type: 'rework.started'; stepId: string; role: string; from: string; round: number }
  | { type: 'instructions.loaded'; stepId: string; role: string; files: InstructionFile[] }
  | { type: 'skill.read'; stepId: string; role: string; skill: string; file: string }
  | { type: 'repo.committed'; branch: string; commit: string; files: number; message: string; secrets?: number; by?: Actor }
  | { type: 'repo.pushed'; remote: string; branch: string; commit: string; by?: Actor };

export type RunEvent = RunEventBody & { seq: number; ts: number; runId: string };

/**
 * 목표에 ID 를 붙여 적은 요구사항 하나의 판정.
 * verified: 그 ID 를 단 테스트가 최종 검증에서 통과로 나왔다. covered: 테스트 파일은 있지만 결과 줄을 확인하지 못했다.
 * failed: 그 테스트가 실패로 나왔다. untested: 그 ID 를 단 테스트가 없다.
 */
export interface RequirementItem {
  id: string;
  text: string;
  status: 'verified' | 'covered' | 'failed' | 'untested';
  /** 그 ID 가 든 테스트 파일 */
  tests: string[];
}

/** `항상` 폴더에 있지만 필요 시 참조로 옮긴 문서와 이유 */
export interface ReferenceDemoted {
  path: string;
  reason: 'chars' | 'media' | 'engine';
}

/** 목록에서 뺀 참조 문서와 이유 */
export interface ReferenceSkipped {
  path: string;
  reason: 'format' | 'size' | 'protected' | 'broken' | 'encrypted' | 'limit';
}

/** 참조 문서 폴더를 미리 확인한 결과(`POST /api/reference/check`) */
export interface ReferenceCheck {
  always: number;
  onDemand: number;
  alwaysChars: number;
  limit: number;
  demoted: ReferenceDemoted[];
  skipped: ReferenceSkipped[];
  skippedMore: number;
}

export type EngineErrorKind = 'timeout' | 'login' | 'limit' | 'spawn' | 'output' | 'other';

/** 엔진이 답하는 동안 받은 양. 기록에는 남지 않고 화면에만 온다. */
export interface CallProgress {
  stepId: string;
  iteration: number;
  bytes: number;
  /** 엔진이 지금 적고 있는 행동(종류와 대상만). 조각으로 답하는 엔진에서만 온다. 아직 실행된 것이 아니다. */
  drafting?: Drafting;
}

/** 답을 받는 중에 읽어 낸, 엔진이 적고 있는 행동. 기록에는 남지 않는다. */
export interface Drafting {
  /** 지금까지 적기 시작한 행동의 수(지금 것 포함) */
  actions: number;
  /** 행동의 종류(`write`, `run` 등) */
  kind: string;
  /** 대상: 경로, 명령, 검색어, 이름. 없으면 빈 글 */
  target: string;
}

/** 대기 중인 승인의 검토 자료 */
export interface ApprovalReview {
  stepId: string;
  /** named: 승인 단계의 설명에 이름이 나온 파일 */
  files: { path: string; named: boolean }[];
  /** 앞서 반려했으면 그 뒤로 달라진 내용 */
  rework?: { reason?: string | null; diff: string; truncated: boolean } | null;
}

export interface EngineCheck {
  installed: boolean;
  version?: string | null;
  ok: boolean;
  durationMs: number;
  errorKind?: EngineErrorKind | null;
  error?: string | null;
  /** 시험 호출에서 CLI 가 실제로 쓴 모델. 모델을 고르지 않았으면 CLI 의 기본(최신 권장) 모델 */
  model?: string | null;
  /** model 이 엔진의 모델 목록에 있는지 */
  modelListed?: boolean | null;
  /** 점검이 목록 맨 앞에 새로 더한 모델 */
  addedModel?: string | null;
  /** 목록에 더하지 못한 이유 */
  modelError?: string | null;
}

/** `.nexus-brief.md` 의 내용 */
export interface BriefFile {
  summary: string;
  fields: Partial<Record<BriefField, string>>;
  picks: Partial<Record<BriefTemplate['kind'], string>>;
}

export interface StatGroup {
  runs: number;
  sopRuns: number;
  completed: number;
  failed: number;
  firstChecks: number;
  firstPassed: number;
  healNeeded: number;
  healed: number;
  blocked: number;
  circuitOpens: number;
}

export interface Dashboard {
  real: StatGroup;
  simulated: StatGroup;
  steps: { sopId: string; stepId: string; title: string; count: number; avgMs: number; avgCalls: number; maxCalls: number }[];
  engines: { engine: string; calls: number; failures: number; avgMs: number; avgPromptChars: number; errors: Record<string, number> }[];
  proposals: { id: string; title: string; resolvedTs: number; before: StatGroup; after: StatGroup }[];
}
