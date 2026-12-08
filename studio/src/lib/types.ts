// Rust 코어(nexus-core::model)가 내보내는 JSON 계약.

export type RoleKind = 'orchestrator' | 'agent' | 'human' | 'harness';

export interface Role {
  id: string;
  name: string;
  title: string;
  kind: RoleKind;
  description?: string | null;
  position?: { x: number; y: number } | null;
}

export interface Step {
  id: string;
  role: string;
  title: string;
  goal?: string | null;
  skills: string[];
  verify?: string | null;
  gate?: 'approval' | 'exit' | null;
  handoff: { to: string; artifact: string }[];
}

export interface Sop {
  id: string;
  name: string;
  description: string;
  interactive?: boolean;
  roles: Role[];
  steps: Step[];
}

export interface SkillMeta {
  name: string;
  description: string;
  stack?: string | null;
  tokens: number;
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
  };
  guardrails: { blocked_commands: string[]; blocked_paths: string[]; scan_secrets: boolean };
  hooks: { pre_exit: string[]; post_edit: Record<string, string[]> };
  exit_criteria: {
    require_hooks_pass: boolean;
    min_test_coverage?: number | null;
    coverage_regex: string;
    max_self_heal_retries: number;
  };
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
}

export interface EngineInfo {
  id: string;
  name: string;
  description?: string | null;
  loginHint?: string | null;
  /** CLI 가 설치돼 있는지. 로그인 여부는 호출해 봐야 안다. */
  available: boolean;
}

export interface WorkspaceFile {
  path: string;
  bytes: number;
}

export interface Bootstrap {
  version: string;
  engines: EngineInfo[];
  provider: string;
  sops: Sop[];
  skills: SkillMeta[];
  harness: HarnessConfig;
  harnessPresets: HarnessPreset[];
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

export type RunEventBody =
  | { type: 'run.started'; sopId: string; goal: string; provider: string; harness: string }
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
  | { type: 'approval.requested'; stepId: string; role: string; summary: string }
  | { type: 'approval.resolved'; stepId: string; role: string; approved: boolean }
  | { type: 'checkpoint.saved'; stepId: string; role: string; hash: string; files: number }
  | { type: 'exit.checked'; stepId: string; role: string; met: boolean; items: ExitItem[] }
  | { type: 'step.completed'; stepId: string; role: string }
  | { type: 'chat.user'; stepId: string; role: string; text: string }
  | { type: 'tool.read'; stepId: string; role: string; path: string; bytes: number }
  | { type: 'engine.call'; stepId: string; role: string; engine: string; durationMs: number; ok: boolean }
  | { type: 'memory.saved'; stepId: string; role: string; text: string }
  | { type: 'turn.failed'; stepId: string; role: string; reason: string }
  | { type: 'run.completed' }
  | { type: 'run.failed'; reason: string }
  | { type: 'run.stopped'; stepId: string; role: string }
  | { type: 'run.resumed'; stepId: string; role: string };

export type RunEvent = RunEventBody & { seq: number; ts: number; runId: string };
