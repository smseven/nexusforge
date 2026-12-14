import type { ExitItem, HandoffKind, RepoLink, RunEvent, Sop } from './types';

export type RoleStatus = 'idle' | 'active' | 'waiting' | 'done' | 'failed';
export type StepStatus = 'pending' | 'active' | 'done' | 'failed';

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
  approval: { stepId: string; role: string; summary: string } | null;
  exit: { met: boolean; items: ExitItem[] } | null;
  loadedSkills: string[];
  /** 작업 폴더가 기존 저장소에서 온 것이면 그 저장소 */
  repo: RepoLink | null;
  /** 이 실행에서 결과 브랜치에 올린 커밋(오래된 것부터) */
  commits: { commit: string; files: number; message: string }[];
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
export function deriveRun(sop: Sop, events: RunEvent[]): RunView {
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
  };
  const role = (id: string) => (view.roles[id] ??= emptyRole());
  const harnessId = sop.roles.find((r) => r.kind === 'harness')?.id;

  for (const e of events) {
    switch (e.type) {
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
        view.approval = { stepId: e.stepId, role: e.role, summary: e.summary };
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
            if (!keptRoles.has(s.role)) {
              Object.assign(role(s.role), { status: 'idle', activity: '', tone: 'muted' });
            }
          }
        } else if (view.steps[e.stepId] === 'failed') {
          view.steps[e.stepId] = 'pending';
        }
        break;
      }
      case 'repo.attached':
        view.repo = { source: e.source, base: e.base, baseBranch: e.baseBranch, branch: e.branch, dirty: e.dirty };
        break;
      case 'repo.committed':
        view.commits.push({ commit: e.commit, files: e.files, message: e.message });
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
