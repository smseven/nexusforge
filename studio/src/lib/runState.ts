import type { Actor, DesignPreview, ExitItem, Finding, HandoffKind, InstructionFile, RepoLink, RunEvent, Sop } from './types';

export type RoleStatus = 'idle' | 'active' | 'waiting' | 'done' | 'failed';
export type StepStatus = 'pending' | 'active' | 'done' | 'failed' | 'skipped';

/** 리뷰 게이트 하나의 마지막 결과 */
export interface ReviewView {
  stepId: string;
  role: string;
  findings: Finding[];
  /** P1 지적 수 */
  blocking: number;
  round: number;
  maxRounds: number;
}

export interface RoleView {
  status: RoleStatus;
  /** 노드에 한 줄로 보여 줄 최근 활동 */
  activity: string;
  tone: 'neutral' | 'ok' | 'bad' | 'warn';
  skills: string[];
  blocked: number;
  retries: number;
  checks: number;
}

export interface RunView {
  status: 'idle' | 'running' | 'completed' | 'failed' | 'stopped';
  harness: string | null;
  /** 멈춘 실행에서 끝내지 못한 단계. 재개하면 여기부터 다시 한다. */
  stoppedAt: string | null;
  failReason: string | null;
  roles: Record<string, RoleView>;
  steps: Record<string, StepStatus>;
  activeStep: string | null;
  approval: { stepId: string; role: string; summary: string; designPreviews: DesignPreview[] } | null;
  exit: { met: boolean; items: ExitItem[] } | null;
  loadedSkills: string[];
  /** 작업 폴더가 기존 저장소에서 온 것이면 그 저장소 */
  repo: RepoLink | null;
  /** 이 실행에서 결과 브랜치에 올린 커밋(오래된 것부터) */
  commits: { commit: string; files: number; message: string }[];
  /** 건너뛴 단계와 그 이유 */
  skipped: Record<string, string>;
  /** 리뷰 게이트마다 마지막 결과(단계 순서대로) */
  reviews: ReviewView[];
  /** 실행을 시작할 때 읽어 둔 저장소 지침 파일 */
  instructions: InstructionFile[];
  /** 지금 답을 기다리는 엔진 호출 */
  call: { stepId: string; iteration: number; maxIterations: number; ts: number; engine: string } | null;
  /**
   * 이 실행에서 마지막으로 부른 엔진과, 그 엔진 CLI 가 실제로 쓴 모델(마지막으로 알려 준 것).
   * `active` 면 지금 그 엔진의 답을 기다리는 중이다. 엔진을 아직 부르지 않았으면(시뮬레이션 포함) null.
   */
  engine: { name: string; model: string | null; active: boolean } | null;
  /** 원격(MCP)으로 시작한 실행이면 그 팀원: SOP 는 `run.started` 의 요청자, 대화는 첫 원격 지시의 사람 */
  requestedBy: Actor | null;
}

/**
 * 되돌린 구간을 뺀 이벤트(Rust 의 `engine::effective_events` 와 같은 규칙).
 * `checkpoint.restored` 를 만나면 그 체크포인트까지의 기록만 남기고 그 뒤를 잇는다.
 * 단계의 체크포인트는 단계를 끝내기 직전에 남으므로, 이어지는 `step.completed` 까지를 체크포인트의 상태로 본다.
 */
export function effectiveEvents(events: RunEvent[]): RunEvent[] {
  let at = -1;
  for (let i = events.length - 1; i >= 0; i--) {
    if (events[i].type === 'checkpoint.restored') {
      at = i;
      break;
    }
  }
  if (at < 0) return events;
  const restored = events[at] as Extract<RunEvent, { type: 'checkpoint.restored' }>;
  const saved = events.slice(0, at).findIndex((e) => e.seq === restored.toSeq);
  if (saved < 0) return events;
  let end = saved + 1;
  const point = events[saved];
  if (point.type === 'checkpoint.saved' && !point.safety) {
    for (let i = saved + 1; i < at; i++) {
      const e = events[i];
      if (e.type === 'step.completed' && e.stepId === point.stepId) {
        end = i + 1;
        break;
      }
      if (e.type !== 'handoff') break;
    }
  }
  return [...effectiveEvents(events.slice(0, end)), ...events.slice(at)];
}

/** 대화로 이어 간 SOP 실행이면 그 지점 뒤의 기록(대화)만. 저장소 연결은 앞에서 가져온다. */
export function chatPart(events: RunEvent[]): RunEvent[] {
  let cut = -1;
  for (let i = events.length - 1; i >= 0; i--) {
    if (events[i].type === 'chat.continued') {
      cut = i;
      break;
    }
  }
  if (cut < 0) return events;
  return [...events.slice(0, cut).filter((e) => e.type === 'repo.attached'), ...events.slice(cut + 1)];
}

const emptyRole = (): RoleView => ({
  status: 'idle',
  activity: '',
  tone: 'neutral',
  skills: [],
  blocked: 0,
  retries: 0,
  checks: 0,
});

/** 이벤트 목록에서 화면 상태를 계산한다. 이벤트만 있으면 언제든 같은 화면을 다시 만들 수 있다. */
export function deriveRun(sop: Sop, all: RunEvent[]): RunView {
  // 커밋은 되돌려도 없던 일이 아니다. 나머지 상태는 되돌린 구간을 뺀 기록으로 계산한다.
  const scoped = sop.interactive ? chatPart(all) : all;
  const events = effectiveEvents(scoped);
  const view: RunView = {
    status: 'idle',
    harness: null,
    failReason: null,
    stoppedAt: null,
    roles: Object.fromEntries(sop.roles.map((r) => [r.id, emptyRole()])),
    steps: Object.fromEntries(sop.steps.map((s) => [s.id, 'pending' as StepStatus])),
    activeStep: null,
    approval: null,
    exit: null,
    loadedSkills: [],
    repo: null,
    commits: [],
    skipped: {},
    reviews: [],
    instructions: [],
    call: null,
    engine: null,
    requestedBy: null,
  };
  const role = (id: string) => (view.roles[id] ??= emptyRole());
  const harnessId = sop.roles.find((r) => r.kind === 'harness')?.id;

  for (const e of scoped) if (e.type === 'repo.committed') view.commits.push({ commit: e.commit, files: e.files, message: e.message });
  // 누가 시작했는지는 되돌려도 바뀌지 않는다. SOP 는 시작 이벤트가, 대화(시작 이벤트가 없다)는 첫 원격 지시가 정한다.
  for (const e of all) {
    if (e.type === 'run.started') {
      view.requestedBy = e.requestedBy ?? null;
      break;
    }
    if (e.type === 'chat.user' && e.by) {
      view.requestedBy = e.by;
      break;
    }
  }
  for (const e of events) {
    if (e.type !== 'engine.started' && e.type !== 'handoff' && e.type !== 'skill.loaded') {
      if (view.call && ('stepId' in e ? e.stepId === view.call.stepId : true)) {
        // 답이 왔거나 단계가 끝났다.
        if (e.type === 'engine.call' || e.type === 'step.completed' || e.type === 'turn.failed' || e.type.startsWith('run.')) view.call = null;
      }
    }
    switch (e.type) {
      case 'engine.started':
        view.call = { stepId: e.stepId, iteration: e.iteration, maxIterations: e.maxIterations, ts: e.ts, engine: e.engine };
        // 모델은 답이 와야 알 수 있다. 같은 엔진이면 앞서 알려 준 모델을 그대로 보여 준다.
        view.engine = { name: e.engine, model: view.engine?.name === e.engine ? view.engine.model : null, active: true };
        break;
      case 'checkpoint.restored':
        if (!sop.interactive) {
          view.status = 'stopped';
          view.approval = null;
          view.activeStep = null;
          view.stoppedAt = null;
          view.exit = null;
        }
        Object.assign(role(e.role), { status: 'idle', activity: `체크포인트로 되돌림`, tone: 'warn' });
        break;
      case 'run.started':
        view.status = 'running';
        view.harness = e.harness;
        break;
      case 'step.started': {
        view.steps[e.stepId] = 'active';
        view.activeStep = e.stepId;
        const r = role(e.role);
        r.status = 'active';
        r.activity = e.title;
        r.tone = 'neutral';
        break;
      }
      case 'skill.loaded': {
        const r = role(e.role);
        if (!r.skills.includes(e.skill)) r.skills.push(e.skill);
        if (!view.loadedSkills.includes(e.skill)) view.loadedSkills.push(e.skill);
        break;
      }
      case 'agent.message':
        Object.assign(role(e.role), { activity: e.text, tone: 'neutral' });
        break;
      case 'tool.write':
        Object.assign(role(e.role), { activity: `파일 쓰기 ${e.path}`, tone: 'neutral' });
        break;
      case 'tool.command':
        Object.assign(role(e.role), {
          activity: `$ ${e.command}`,
          tone: e.exitCode === 0 ? 'ok' : 'bad',
        });
        break;
      case 'guardrail.blocked': {
        const r = role(e.role);
        r.blocked += 1;
        r.activity = `차단됨: ${e.target}`;
        r.tone = 'bad';
        if (harnessId) {
          const h = role(harnessId);
          h.blocked += 1;
          h.activity = `차단: ${e.detail}`;
          h.tone = 'bad';
        }
        break;
      }
      case 'hook.result': {
        const h = role(e.role);
        h.checks += 1;
        h.activity = e.result.passed
          ? `검증 통과 (${e.result.duration_ms}ms)`
          : `검증 실패: ${e.result.diagnostics[0]?.message ?? '오류'}`;
        h.tone = e.result.passed ? 'ok' : 'bad';
        if (e.phase === 'post_edit' && h.status !== 'done') h.status = 'idle';
        break;
      }
      case 'selfheal.retry': {
        const r = role(e.role);
        r.retries += 1;
        r.activity = `자가 수정 ${e.attempt}/${e.max}`;
        r.tone = 'warn';
        break;
      }
      case 'circuit.open':
        Object.assign(role(e.role), { activity: `서킷 브레이커 열림 (${e.attempts}회 실패)`, tone: 'bad', status: 'failed' });
        break;
      case 'handoff':
        if (e.kind === 'verify') {
          Object.assign(role(e.to), { status: 'active', activity: `${e.artifact} 검증 중`, tone: 'neutral' });
        }
        break;
      case 'approval.requested':
        view.approval = { stepId: e.stepId, role: e.role, summary: e.summary, designPreviews: e.designPreviews ?? [] };
        Object.assign(role(e.role), { status: 'waiting', activity: '승인을 기다리는 중', tone: 'warn' });
        break;
      case 'approval.resolved':
        view.approval = null;
        Object.assign(role(e.role), {
          activity: e.approved ? '승인함' : '반려함',
          tone: e.approved ? 'ok' : 'bad',
        });
        break;
      case 'requirements.checked': {
        const lacking = e.items.filter((item) => item.status === 'failed' || item.status === 'untested').length;
        Object.assign(role(e.role), {
          activity: lacking === 0 ? `요구사항 ${e.items.length}개에 테스트 있음` : `요구사항 ${lacking}개에 통과한 테스트 없음`,
          tone: lacking === 0 ? 'ok' : 'warn',
        });
        break;
      }
      case 'exit.checked':
        view.exit = { met: e.met, items: e.items };
        Object.assign(role(e.role), {
          activity: e.met ? '완료 조건 충족' : '완료 조건 미충족',
          tone: e.met ? 'ok' : 'bad',
        });
        break;
      case 'step.completed':
        // 건너뛴 단계도 끝난 것으로 기록되지만, 화면에는 건너뜀으로 남긴다.
        if (view.steps[e.stepId] === 'skipped') break;
        view.steps[e.stepId] = 'done';
        role(e.role).status = 'done';
        // 대화형에서는 턴이 끝나면 다음 지시를 기다린다.
        if (sop.interactive) view.status = 'idle';
        break;
      case 'chat.user':
        view.status = 'running';
        Object.assign(role(e.role), { status: 'done', activity: e.text, tone: 'neutral' });
        break;
      case 'tool.read':
        Object.assign(role(e.role), { activity: `파일 읽기 ${e.path}`, tone: 'neutral' });
        break;
      case 'tool.search':
        Object.assign(role(e.role), { activity: `검색 ${e.query}`, tone: 'neutral' });
        break;
      case 'reference.read':
        Object.assign(role(e.role), { activity: `참조 문서 읽기 ${e.path}`, tone: 'neutral' });
        break;
      case 'memory.saved':
        Object.assign(role(e.role), { activity: `기억함: ${e.text}`, tone: 'ok' });
        break;
      case 'engine.call':
        if (!e.ok) Object.assign(role(e.role), { activity: '엔진 호출 실패', tone: 'bad' });
        view.engine = { name: e.engine, model: e.model ?? (view.engine?.name === e.engine ? view.engine.model : null), active: false };
        break;
      case 'turn.failed':
        Object.assign(role(e.role), { activity: e.reason.split(/\r?\n/)[0], tone: 'bad' });
        break;
      case 'run.completed':
        view.status = 'completed';
        view.activeStep = null;
        break;
      case 'run.stopped': {
        view.status = 'stopped';
        view.stoppedAt = e.stepId || null;
        view.approval = null;
        view.activeStep = null;
        if (e.stepId) view.steps[e.stepId] = 'pending';
        if (e.role) Object.assign(role(e.role), { status: 'idle', activity: '중단됨 · 재개하면 이 단계부터 다시 합니다', tone: 'warn' });
        break;
      }
      case 'run.resumed': {
        view.status = 'running';
        view.stoppedAt = null;
        view.failReason = null;
        view.exit = null;
        // 재개는 이 단계부터 다시 한다. 게이트에서 반려·미달이면 이미 끝낸 앞 단계로 돌아가므로, 그 뒤 단계도 다시 대기다.
        const from = sop.steps.findIndex((s) => s.id === e.stepId);
        if (from >= 0) {
          const rerun = sop.steps.slice(from);
          const keptRoles = new Set(sop.steps.slice(0, from).map((s) => s.role));
          for (const s of rerun) {
            view.steps[s.id] = 'pending';
            delete view.skipped[s.id];
            if (!keptRoles.has(s.role)) {
              Object.assign(role(s.role), { status: 'idle', activity: '', tone: 'neutral' });
            }
          }
        } else if (view.steps[e.stepId] === 'failed') {
          view.steps[e.stepId] = 'pending';
        }
        break;
      }
      case 'step.skipped':
        view.steps[e.stepId] = 'skipped';
        view.skipped[e.stepId] = e.detail;
        break;
      case 'review.checked': {
        const review: ReviewView = {
          stepId: e.stepId,
          role: e.role,
          findings: e.findings,
          blocking: e.blocking,
          round: e.round,
          maxRounds: e.maxRounds,
        };
        const at = view.reviews.findIndex((r) => r.stepId === e.stepId);
        if (at >= 0) view.reviews[at] = review;
        else view.reviews.push(review);
        const order = (id: string) => sop.steps.findIndex((s) => s.id === id);
        view.reviews.sort((a, b) => order(a.stepId) - order(b.stepId));
        Object.assign(role(e.role), {
          activity: e.blocking > 0 ? `P1 지적 ${e.blocking}건 · ${e.round}번째 리뷰` : `리뷰 통과 · 지적 ${e.findings.length}건`,
          tone: e.blocking > 0 ? 'bad' : 'ok',
        });
        if (e.blocking > 0) view.steps[e.stepId] = 'failed';
        break;
      }
      case 'rework.started': {
        // 리뷰의 P1 때문에 이 단계부터 다시 한다. 그 뒤 단계도 다시 대기다.
        const from = sop.steps.findIndex((s) => s.id === e.stepId);
        for (const s of sop.steps.slice(Math.max(from, 0))) {
          view.steps[s.id] = 'pending';
          delete view.skipped[s.id];
        }
        Object.assign(role(e.role), { activity: `리뷰 지적을 고치는 중 (${e.round}번째 재작업)`, tone: 'warn' });
        break;
      }
      case 'instructions.loaded':
        view.instructions = e.files;
        break;
      case 'skill.read':
        Object.assign(role(e.role), { activity: `스킬 참조 ${e.skill}/${e.file}`, tone: 'neutral' });
        break;
      case 'repo.attached':
        view.repo = { source: e.source, base: e.base, baseBranch: e.baseBranch, branch: e.branch, dirty: e.dirty };
        break;
      case 'run.failed':
        view.status = 'failed';
        view.failReason = e.reason;
        view.approval = null;
        if (view.activeStep) {
          view.steps[view.activeStep] = 'failed';
          const step = sop.steps.find((s) => s.id === view.activeStep);
          if (step) role(step.role).status = 'failed';
        }
        break;
    }
  }
  // 답을 기다리는 호출이 끝났으면(답, 단계 끝, 중단) 작동 중이 아니다.
  if (view.engine) view.engine.active = view.call !== null;
  return view;
}

export interface EdgeSpec {
  id: string;
  source: string;
  target: string;
  kind: HandoffKind;
  labels: string[];
}

export const edgeId = (from: string, to: string, kind: HandoffKind) => `${from}->${to}:${kind}`;

/** SOP 의 인수인계(handoff)와 검증(verify) 관계를 그래프 엣지로 바꾼다. */
export function sopEdges(sop: Sop): EdgeSpec[] {
  const edges = new Map<string, EdgeSpec>();
  const add = (source: string, target: string, kind: HandoffKind, label: string) => {
    const id = edgeId(source, target, kind);
    const edge = edges.get(id) ?? { id, source, target, kind, labels: [] };
    if (label && !edge.labels.includes(label)) edge.labels.push(label);
    edges.set(id, edge);
  };
  for (const step of sop.steps) {
    for (const h of step.handoff) add(step.role, h.to, 'artifact', h.artifact);
    if (step.verify) {
      add(step.role, step.verify, 'verify', '검증 요청');
      add(step.verify, step.role, 'feedback', '진단');
    }
  }
  return [...edges.values()];
}
