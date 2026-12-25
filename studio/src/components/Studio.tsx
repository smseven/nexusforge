'use client';

import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import { api, subscribe } from '@/lib/api';
import { loadNotifyPref, saveNotifyPref, useAttention } from '@/lib/attention';
import { chatPart, deriveRun, edgeId } from '@/lib/runState';
import type { Bootstrap, CallProgress, EngineInfo, HarnessConfig, RepoLink, RunConfig, RunEvent, RunSummary, SandboxStatus, SkillMeta, Sop } from '@/lib/types';
import { clipLine } from '@/lib/ui';

import { ApprovalCard } from './ApprovalCard';
import { encodeFiles, PendingFiles, useAttachments } from './Attachments';
import { CallStatus, EngineBadge } from './CallStatus';
import { Changes } from './Changes';
import { Chat, type PendingFile } from './Chat';
import { Dashboard } from './Dashboard';
import { EngineManager } from './EngineManager';
import { ElapsedTime } from './ElapsedTime';
import { Files } from './Files';
import { FolderPicker } from './FolderPicker';
import { Graph, type Pulse } from './Graph';
import { HarnessGenerator, type AppliedHarness } from './HarnessGenerator';
import { History } from './History';
import { Insights } from './Insights';
import { Memory } from './Memory';
import { RemoteAccess } from './RemoteAccess';
import { Preview } from './Preview';
import { DesignReview } from './DesignReview';
import { FlowBadge } from './FlowBadge';
import { ProjectBrief, assembleBrief, emptyBrief, loadDraft, saveDraft, type ProjectBriefValue } from './ProjectBrief';
import { ThemeToggle } from './ThemeToggle';
import { FolderIcon, ReferenceBadge, ReferenceField, loadReferencePath, saveReferencePath, useReferenceCheck } from './ReferenceField';
import { Timeline } from './Timeline';

type Mode = 'chat' | 'sop';
type Tab = 'chat' | 'files' | 'changes' | 'timeline' | 'harness' | 'skills' | 'memory';

/** SOP 파일에 적힌 예시 목표. 없으면 빈칸으로 두고 placeholder 가 안내한다. */
const exampleGoal = (sops: Sop[], id: string) => sops.find((s) => s.id === id)?.example_goal ?? '';

/** 적어 둔 저장소 경로를 시작 전에 확인한 결과 */
type RepoCheck =
  | { path: string; state: 'checking' }
  | { path: string; state: 'bad'; error: string }
  | { path: string; state: 'ok'; repo: Omit<RepoLink, 'branch'>; stacks: string[]; presets: string[] };

/** 새로 고쳐도 진행 중인 대화와 실행으로 돌아올 수 있게 탭에 저장해 두는 것 */
interface SavedSession {
  mode: Mode;
  repoPath: string;
  /** 참조 문서 폴더. 예전에 저장한 세션에는 없다. */
  referencePath?: string;
  applied: AppliedHarness | null;
  brief: ProjectBriefValue | null;
  chat: { id: string; workspace: string; harness: string; engineId: string; modelId?: string } | null;
  sop: { runId: string; sopId: string; sopEngine: string; sopModel?: string; goal: string } | null;
}

/** 여러 줄 글의 첫 줄 */
const firstLine = (text: string) => text.split('\n')[0].trimEnd();

/** 이벤트를 목록 끝에 붙인다. 구독이 겹쳐 같은 번호(`seq`)가 다시 와도 한 번만 남긴다. */
const appendEvent = (list: RunEvent[], event: RunEvent) => (list.some((x) => x.seq === event.seq) ? list : [...list, event]);


const SESSION_KEY = 'nexusforge.session';
const ARCHIVED_NOTE = '끝나지 않고 중단됨';

function loadSession(): SavedSession | null {
  try {
    const saved = JSON.parse(sessionStorage.getItem(SESSION_KEY) ?? 'null') as SavedSession | null;
    return saved && (saved.mode === 'chat' || saved.mode === 'sop') ? saved : null;
  } catch {
    return null;
  }
}

function HarnessSummary({ config, source }: { config: HarnessConfig; source: string }) {
  const hooks = Object.entries(config.hooks.post_edit);
  const exit = config.exit_criteria;
  return (
    <div className="panel-scroll">
      <p className="panel-note">{source}</p>
      <h4>샌드박스</h4>
      <dl className="rules">
        <dt>실행 위치</dt>
        <dd>
          {config.sandbox.runtime === 'docker' ? (
            <code className="rule ok">Docker 컨테이너</code>
          ) : (
            <code className="rule bad">이 PC 에서 직접 (격리 없음)</code>
          )}
        </dd>
        {config.sandbox.runtime === 'docker' && (
          <>
            <dt>이미지</dt>
            <dd><code className="rule">{config.sandbox.image}</code></dd>
            <dt>네트워크</dt>
            <dd>{config.sandbox.network === 'none' ? '차단' : config.sandbox.network}</dd>
            <dt>자원</dt>
            <dd>메모리 {config.sandbox.memory_mb}MB · CPU {config.sandbox.cpus} · 명령당 {Math.round(config.sandbox.timeout_ms / 1000)}초</dd>
            {config.sandbox.packages && config.sandbox.packages.length > 0 && (
              <>
                <dt>미리 받아 둔 패키지</dt>
                <dd className="packages">
                  {config.sandbox.packages.map((p) => (
                    <code key={p} className="rule">{p}</code>
                  ))}
                </dd>
              </>
            )}
            <dt>보이는 범위</dt>
            <dd>작업 폴더만 마운트, 그 밖은 읽기 전용</dd>
          </>
        )}
      </dl>
      <h4>가드레일</h4>
      <dl className="rules">
        <dt>대화 한도</dt>
        <dd>지시 하나에 엔진과 최대 {config.chat?.max_iterations ?? 12}번</dd>
        <dt>차단 명령</dt>
        <dd>{config.guardrails.blocked_commands.map((c) => <code key={c} className="rule bad">{c}</code>)}</dd>
        <dt>허용 명령</dt>
        <dd>
          {config.sandbox.allowed_commands.length === 0
            ? '제한 없음'
            : config.sandbox.allowed_commands.map((c) => <code key={c} className="rule ok">{c}</code>)}
        </dd>
        <dt>보호 경로</dt>
        <dd>{config.guardrails.blocked_paths.map((c) => <code key={c} className="rule bad">{c}</code>)}</dd>
        <dt>시크릿 스캔</dt>
        <dd>{config.guardrails.scan_secrets ? '켜짐' : '꺼짐'}</dd>
      </dl>
      <h4>검증 훅</h4>
      <dl className="rules">
        {hooks.map(([lang, commands]) => (
          <div key={lang} className="rule-group">
            <dt>수정 후 · {lang}</dt>
            <dd>{commands.map((c) => <code key={c} className="rule">{c}</code>)}</dd>
          </div>
        ))}
        <dt>완료 직전</dt>
        <dd>{config.hooks.pre_exit.map((c) => <code key={c} className="rule">{c}</code>)}</dd>
        <dt>명령 제한 시간</dt>
        <dd>{config.sandbox.timeout_ms / 1000}초</dd>
      </dl>
      <h4>완료 조건</h4>
      <dl className="rules">
        <dt>검증 훅 통과</dt>
        <dd>{exit.require_hooks_pass ? '필수' : '선택'}</dd>
        <dt>커버리지</dt>
        <dd>{exit.min_test_coverage == null ? '기준 없음' : `${exit.min_test_coverage}% 이상`}</dd>
        <dt>자가 수정 한도</dt>
        <dd>{exit.max_self_heal_retries}회, 넘으면 서킷 브레이커</dd>
        <dt>요구사항 추적</dt>
        <dd>{exit.require_requirements ? '필수: 요구사항 ID 마다 통과한 테스트가 있어야 완료' : '참고: 판정만 기록'}</dd>
      </dl>
    </div>
  );
}

function SkillList({ skills, used, loaded }: { skills: SkillMeta[]; used: Set<string>; loaded: string[] }) {
  return (
    <div className="panel-scroll">
      <p className="panel-note">
        스킬은 목록만 먼저 알려 두고, 본문은 에이전트가 필요하다고 판단할 때(SOP 에서는 단계가 요구할 때)만 로드합니다. skills 폴더에 SKILL.md 를 추가하면 여기에 나타납니다.
      </p>
      {skills.map((s) => (
        <div key={s.name} className={`skill${loaded.includes(s.name) ? ' is-loaded' : ''}`}>
          <div className="skill-head">
            <code>{s.name}</code>
            {s.stack && <span className="chip">{s.stack}</span>}
            {loaded.includes(s.name) ? (
              <span className="chip chip-ok">로드됨</span>
            ) : used.has(s.name) ? (
              <span className="chip chip-skill">이 SOP 에서 사용</span>
            ) : null}
            <small>약 {s.tokens} 토큰</small>
          </div>
          <p>{s.description}</p>
        </div>
      ))}
    </div>
  );
}

export function Studio() {
  const [boot, setBoot] = useState<Bootstrap | null>(null);
  const [bootError, setBootError] = useState<string | null>(null);
  const [mode, setMode] = useState<Mode>('chat');
  const [tab, setTab] = useState<Tab>('chat');
  // 왼쪽 영역: 역할 그래프 또는 개발 중인 앱의 미리보기
  const [canvasTab, setCanvasTab] = useState<'graph' | 'preview' | 'design'>('graph');
  const [selected, setSelected] = useState<string | null>(null);
  const [applied, setApplied] = useState<AppliedHarness | null>(null);
  const [generatorOpen, setGeneratorOpen] = useState(false);
  const [insightsOpen, setInsightsOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [pulses, setPulses] = useState<Pulse[]>([]);
  const [sandbox, setSandbox] = useState<SandboxStatus | null>(null);
  const [pulling, setPulling] = useState(false);
  // 작업 대상인 기존 저장소 경로. 비워 두면 빈 작업 폴더에서 시작한다.
  const [repoPath, setRepoPath] = useState('');
  // 에이전트가 참조할 문서 폴더. 브리프와 따로 기억하고, 비워 두면 참조 문서 없이 시작한다.
  const [referencePath, setReferencePathState] = useState('');
  const [referenceFolderOpen, setReferenceFolderOpen] = useState(false);
  const setReferencePath = (path: string) => {
    setReferencePathState(path);
    saveReferencePath(path);
  };
  useEffect(() => setReferencePathState(loadReferencePath()), []);
  // 프로젝트 설정에서 작성한 브리프. 적용하면 SOP 의 목표와 대화의 프로젝트 브리프가 된다.
  const [brief, setBrief] = useState<ProjectBriefValue | null>(null);
  const [briefOpen, setBriefOpen] = useState(false);
  // 저장해 둔 초안은 설정 화면을 열 때 한 번만 읽는다. 그리는 동안마다 저장소를 읽고 풀지 않는다.
  const savedDraft = useMemo(() => (briefOpen ? loadDraft() : null), [briefOpen]);
  // 목표 칸 옆의 AI 버튼으로 열었을 때: 그 줄을 한 줄 요약으로 넣고 곧바로 AI 초안을 받는다.
  const [briefAuto, setBriefAuto] = useState<string | null>(null);
  useEffect(() => {
    if (!briefOpen) setBriefAuto(null);
  }, [briefOpen]);
  // 적어 둔 저장소 경로를 시작 전에 확인한 결과
  const [repoCheck, setRepoCheck] = useState<RepoCheck | null>(null);
  // 커밋하지 않은 변경을 두고 떠나려 할 때, 사용자가 확인할 때까지 미뤄 둔 동작
  const [pendingLeave, setPendingLeave] = useState<{ label: string; count: number; go: () => void } | null>(null);
  const [checkingSandbox, setCheckingSandbox] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [enginesOpen, setEnginesOpen] = useState(false);
  const [remoteOpen, setRemoteOpen] = useState(false);
  const [statsOpen, setStatsOpen] = useState(false);
  const [exportOpen, setExportOpen] = useState(false);
  // 승인 카드에서 열어 달라고 한 산출물. 산출물 탭이 이것을 연다.
  const [exported, setExported] = useState<string | null>(null);
  // 내보낸 경로 알림은 잠시 뒤에 스스로 닫는다. 입력 칸을 가리지 않게 한다.
  useEffect(() => {
    if (!exported) return;
    const timer = setTimeout(() => setExported(null), 10_000);
    return () => clearTimeout(timer);
  }, [exported]);
  const [fileRequest, setFileRequest] = useState<{ path: string; n: number } | null>(null);
  // 답을 기다리는 엔진 호출이 지금까지 받은 양(기록에 남지 않고 화면에만 온다)
  const [progress, setProgress] = useState<CallProgress | null>(null);
  const [notify, setNotify] = useState(false);
  useEffect(() => setNotify(loadNotifyPref()), []);
  const [folderOpen, setFolderOpen] = useState(false);
  // 지난 실행을 읽기 전용으로 연 상태. 서버가 기억하지 못하고 실행 설정 스냅샷으로 되살릴 수도 없어, 이어서 지시하거나 재개할 수 없다.
  const [chatArchived, setChatArchived] = useState(false);
  const [sopArchived, setSopArchived] = useState(false);

  // SOP 실행
  const [sopId, setSopId] = useState('');
  const [goal, setGoal] = useState('');
  // 다음 실행에서 뺄 단계(SOP 에 optional 로 적힌 단계만). SOP 를 바꾸면 비운다.
  const [skipSteps, setSkipSteps] = useState<string[]>([]);
  const [sopEvents, setSopEvents] = useState<RunEvent[]>([]);
  const [runId, setRunId] = useState<string | null>(null);
  const sopStream = useRef<(() => void) | null>(null);
  const sopStreamOpen = useRef(false);

  // 대화형 개발
  const [engineId, setEngineId] = useState('');
  // 엔진마다 고르는 모델. 비어 있으면 CLI 의 기본 모델을 쓴다. 엔진을 바꾸면 비운다.
  const [modelId, setModelId] = useState('');
  const [sopModel, setSopModel] = useState('');
  const [chat, setChat] = useState<{ id: string; workspace: string; harness: string } | null>(null);
  const [chatEvents, setChatEvents] = useState<RunEvent[]>([]);
  const [sending, setSending] = useState(false);
  const [sopEngine, setSopEngine] = useState('');
  // SOP 목표에 붙일 자료. 모든 단계의 에이전트가 함께 본다.
  const sopEngineInfo = boot?.engines.find((e) => e.id === sopEngine) ?? null;
  const sopFiles = useAttachments(sopEngineInfo?.attachments ?? [], sopEngineInfo?.name ?? 'AI 엔진');
  const sopPicker = useRef<HTMLInputElement>(null);
  // 중단을 요청했지만 엔진이 아직 안전한 지점에 닿지 않은 상태
  const [stopRequested, setStopRequested] = useState(false);
  const chatStream = useRef<(() => void) | null>(null);
  // 프리셋 생성이 끝나기 전에 다른 SOP 를 고르면 늦게 온 결과를 버린다.
  const latestSop = useRef('');

  /** SOP 가 권장하는 하네스를 적용한다. 사용자가 직접 고른 하네스가 있으면 그대로 둔다. */
  const applySopHarness = async (next: Sop | undefined, presets: Bootstrap['harnessPresets'], current: AppliedHarness | null) => {
    latestSop.current = next?.id ?? '';
    if (current && !current.fromSop) return;
    if (!next?.harness_preset) {
      if (current?.fromSop) setApplied(null);
      return;
    }
    if (current?.fromSop === next.id) return;
    try {
      const generated = await api.generate([next.harness_preset], 'standard');
      if (latestSop.current !== next.id) return;
      const name = presets.find((p) => p.id === next.harness_preset)?.name ?? next.harness_preset;
      setApplied({ toml: generated.toml, label: `${name} · SOP 권장`, config: generated.config, fromSop: next.id });
    } catch (e) {
      setError(`SOP 권장 하네스를 적용하지 못했습니다: ${(e as Error).message}`);
    }
  };

  /**
   * 새로 고치기 전에 하던 대화나 실행으로 돌아간다. 서버가 그 실행을 기억하고 있을 때만 된다
   * (서버를 다시 시작했으면 조용히 새로 시작한다). 돌아갔으면 true.
   */
  const restoreSession = async (b: Bootstrap): Promise<boolean> => {
    const saved = loadSession();
    if (!saved || (!saved.chat && !saved.sop)) return false;
    // 기록이 남아 있는 실행만 돌아갈 수 있다. 서버가 기억하지 못하는 실행은 읽기 전용으로 연다.
    let known: RunSummary[];
    try {
      known = (await api.runs()).runs;
    } catch {
      return false;
    }
    const chatRun = known.find((r) => r.id === saved.chat?.id);
    const sopRun = known.find((r) => r.id === saved.sop?.runId);
    if (!chatRun && !sopRun) {
      sessionStorage.removeItem(SESSION_KEY);
      return false;
    }
    setRepoPath(saved.repoPath);
    if (saved.referencePath !== undefined) setReferencePathState(saved.referencePath);
    setApplied(saved.applied);
    setBrief(saved.brief);
    if (saved.sop && sopRun && b.sops.some((s) => s.id === saved.sop?.sopId)) {
      const { runId, sopId, sopEngine, goal } = saved.sop;
      setSopArchived(!sopRun.live);
      latestSop.current = sopId;
      setSopId(sopId);
      setSopEngine(sopEngine);
      setSopModel(saved.sop.sopModel ?? '');
      setGoal(goal);
      setRunId(runId);
      attachSopStream(runId, true);
    }
    if (saved.chat && chatRun) {
      const { id: chatId, workspace, harness, engineId } = saved.chat;
      setChatArchived(!chatRun.live);
      setEngineId(engineId);
      setModelId(saved.chat.modelId ?? '');
      setChat({ id: chatId, workspace, harness });
      chatStream.current = subscribe(
        chatId,
        (event) => {
          setChatEvents((list) => appendEvent(list, event));
          pulse(event);
        },
        () => setError('서버와의 연결이 끊겼습니다. 새 대화를 시작하세요.'),
        // 대화는 끝나지 않는다. 대화로 이어 간 실행에는 SOP 때의 `run.completed` 가 있어도 닫지 않는다.
        true,
        setProgress,
      );
    }
    setMode(saved.mode);
    setTab(saved.mode === 'chat' ? 'chat' : 'timeline');
    return true;
  };

  // biome-ignore lint/correctness/useExhaustiveDependencies: 앱을 켤 때 한 번만 한다(설정 읽기, 지난 실행으로 돌아가기). 끝날 때 구독을 닫는다
  useEffect(() => {
    api
      .bootstrap()
      .then(async (b) => {
        const first = b.sops.find((s) => !s.interactive)?.id ?? '';
        setSopId(first);
        setGoal(exampleGoal(b.sops, first));
        setEngineId(b.engines.find((e) => e.available)?.id ?? b.engines[0]?.id ?? '');
        setSopEngine(b.engines.find((e) => e.available)?.id ?? '');
        if (!b.sops.some((s) => s.interactive) || b.engines.length === 0) {
          setMode('sop');
          setTab('timeline');
        }
        const restored = await restoreSession(b);
        // 돌아간 실행에는 그때 쓰던 하네스가 이미 정해져 있다. 새로 시작할 때만 SOP 권장 하네스를 적용한다.
        if (!restored) void applySopHarness(b.sops.find((s) => s.id === first), b.harnessPresets, null);
        setBoot(b);
      })
      .catch((e: Error) => setBootError(e.message));
    return () => {
      sopStream.current?.();
      chatStream.current?.();
    };
  }, []);

  // 적용할 하네스가 바뀌면 샌드박스 준비 상태를 다시 확인한다.
  const appliedToml = applied?.toml;
  useEffect(() => {
    let stale = false;
    setSandbox(null);
    api
      .sandboxStatus(appliedToml)
      .then((st) => !stale && setSandbox(st))
      .catch(() => {});
    return () => {
      stale = true;
    };
  }, [appliedToml]);

  /** Docker 를 켰거나 이미지를 받은 뒤, 새로 고치지 않고 샌드박스 상태를 다시 묻는다. */
  const recheckSandbox = async () => {
    setCheckingSandbox(true);
    try {
      setSandbox(await api.sandboxStatus(appliedToml));
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setCheckingSandbox(false);
    }
  };

  // 진행 중인 대화와 실행을 탭에 적어 둔다. 새로 고치면 `restoreSession` 이 여기서 읽는다.
  useEffect(() => {
    if (!boot) return;
    const session: SavedSession = {
      mode,
      repoPath,
      referencePath,
      applied,
      brief,
      chat: chat ? { ...chat, engineId, modelId } : null,
      sop: runId ? { runId, sopId, sopEngine, sopModel, goal } : null,
    };
    try {
      sessionStorage.setItem(SESSION_KEY, JSON.stringify(session));
    } catch {
      // 저장하지 못해도 화면은 그대로 쓸 수 있다.
    }
  }, [boot, mode, repoPath, referencePath, applied, brief, chat, engineId, modelId, runId, sopId, sopEngine, sopModel, goal]);

  // 참조 문서 폴더도 시작하기 전에 확인해 둔다. 시뮬레이션(엔진 없는 SOP)은 문서를 참조하지 않는다.
  const referenceSimulated = mode !== 'chat' && !sopEngine;
  const referenceCheck = useReferenceCheck(
    referencePath,
    mode === 'chat' ? engineId : sopEngine,
    !referenceSimulated && (mode === 'chat' ? chat === null : runId === null),
  );

  // 저장소 경로를 적으면 시작하기 전에 확인해 둔다: 저장소가 맞는지, 어디서 가져오는지, 어떤 스택인지.
  const repoLocked = mode === 'chat' && chat !== null;
  useEffect(() => {
    const path = repoPath.trim();
    if (!path || repoLocked) {
      setRepoCheck(null);
      return;
    }
    let stale = false;
    setRepoCheck({ path, state: 'checking' });
    const timer = setTimeout(() => {
      api
        .inspectRepo(path)
        .then((r) => !stale && setRepoCheck({ path, state: 'ok', ...r }))
        .catch((e: Error) => !stale && setRepoCheck({ path, state: 'bad', error: e.message }));
    }, 500);
    return () => {
      stale = true;
      clearTimeout(timer);
    };
  }, [repoPath, repoLocked]);

  /** 저장소에서 감지한 스택에 맞는 하네스 프리셋을 적용한다. */
  const applyRepoHarness = async (check: Extract<RepoCheck, { state: 'ok' }>) => {
    try {
      const generated = await api.generate(check.presets, 'standard');
      const names = check.presets.map((id) => boot?.harnessPresets.find((p) => p.id === id)?.name ?? id).join(' + ');
      setApplied({ toml: generated.toml, label: `${names} · 저장소 감지`, config: generated.config, fromRepo: check.path });
    } catch (e) {
      setError(`하네스 프리셋을 적용하지 못했습니다: ${(e as Error).message}`);
    }
  };

  // 이미지를 만드는 동안에는 2초마다 진행을 다시 묻는다. 끝나면 멈춘다.
  const building = sandbox?.build?.state === 'running';
  useEffect(() => {
    if (!building) return;
    const timer = setInterval(() => {
      api.sandboxStatus(appliedToml).then(setSandbox).catch(() => {});
    }, 2000);
    return () => clearInterval(timer);
  }, [building, appliedToml]);

  /** 하네스의 이미지를 정의(templates/images)로 만든다. 몇 분 걸리고, 빌드할 때만 네트워크를 쓴다. */
  const buildImage = async () => {
    setError(null);
    try {
      setSandbox(await api.sandboxBuild(appliedToml));
    } catch (e) {
      setError(`이미지를 만들지 못했습니다: ${(e as Error).message}`);
    }
  };

  const pullImage = async () => {
    setPulling(true);
    setError(null);
    try {
      setSandbox(await api.sandboxPull(appliedToml));
    } catch (e) {
      setError(`이미지를 받지 못했습니다: ${(e as Error).message}`);
    } finally {
      setPulling(false);
    }
  };

  const interactiveSop = boot?.sops.find((s) => s.interactive) ?? null;
  const sop = mode === 'chat' ? interactiveSop : (boot?.sops.find((s) => s.id === sopId) ?? null);
  const events = mode === 'chat' ? chatEvents : sopEvents;
  const archived = mode === 'chat' ? chatArchived : sopArchived;
  // 열어 둔 실행을 시작할 때 고정한 설정. 하네스 탭이 지금 적용된 하네스가 아니라 그 실행의 하네스를 보여 준다.
  const openRunId = mode === 'chat' ? (chat?.id ?? null) : runId;
  const [runConfig, setRunConfig] = useState<RunConfig | null>(null);
  useEffect(() => {
    if (!openRunId) {
      setRunConfig(null);
      return;
    }
    let stale = false;
    // 스냅샷을 남기기 전에 만든 실행에는 없다. 그때는 지금 적용된 하네스를 보여 준다.
    api.runConfig(openRunId).then((config) => {
      if (stale) return;
      setRunConfig(config);
      // 상단 바의 엔진·모델도 그 실행의 것으로 맞춘다. 지난 실행을 열었을 때 지금 고른 엔진이 보이면
      // 붙일 수 있는 자료 종류까지 잘못 표시된다.
      const known = config.engine !== null && boot?.engines.some((e) => e.id === config.engine);
      if (config.kind === 'chat' && known) {
        setEngineId(config.engine ?? '');
        setModelId(config.model ?? '');
      } else if (config.kind === 'sop' && (known || config.engine === null)) {
        setSopEngine(config.engine ?? '');
        setSopModel(config.model ?? '');
      }
    }, () => {
      if (!stale) setRunConfig(null);
    });
    return () => {
      stale = true;
    };
  }, [openRunId, boot]);
  const run = useMemo(() => {
    if (!sop) return null;
    const view = deriveRun(sop, events);
    // 읽기 전용으로 연 지난 실행은 더 진행되지 않는다. 끝나지 않은 채 남았어도 진행 중이나 승인 대기로 보이지 않게 한다.
    if (archived) {
      view.approval = null;
      view.activeStep = null;
      if (view.status === 'running') view.status = 'stopped';
      for (const id of Object.keys(view.steps)) if (view.steps[id] === 'active') view.steps[id] = 'pending';
      for (const role of Object.values(view.roles)) {
        if (role.status === 'active' || role.status === 'waiting') {
          Object.assign(role, { status: 'idle', activity: ARCHIVED_NOTE, tone: 'warn' });
        }
      }
    }
    return view;
  }, [sop, events, archived]);
  const designStep = run?.approval?.designPreviews.length ? run.approval.stepId : null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: 설계 승인이 시작되거나 다른 실행을 열 때 시안 탭으로 옮긴다. openRunId 는 그때를 알리는 값이다
  useEffect(() => {
    if (designStep) {
      setCanvasTab('design');
      setTab('timeline');
    } else {
      setCanvasTab((current) => current === 'design' ? 'graph' : current);
    }
  }, [designStep, openRunId]);
  const usedEdges = useMemo(() => {
    const set = new Set<string>();
    for (const e of events) if (e.type === 'handoff') set.add(edgeId(e.from, e.to, e.kind));
    return set;
  }, [events]);
  // 작업 폴더가 바뀌었을 수 있는 이벤트 수. 파일 탭이 이 값을 보고 목록을 다시 읽는다.
  const fileVersion = useMemo(
    () => events.filter((e) => e.type === 'tool.write' || e.type === 'tool.command' || e.type === 'step.completed').length,
    [events],
  );

  const memoryVersion = useMemo(() => chatEvents.filter((e) => e.type === 'memory.saved').length, [chatEvents]);

  // 보낸 지시가 이벤트로 도착하면 "보내는 중"을 끈다. 그때부터는 이벤트가 진행 상태를 알려 준다.
  const chatAsks = useMemo(() => chatEvents.filter((e) => e.type === 'chat.user').length, [chatEvents]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: 보낸 지시가 기록에 나타나면(chat.user) 보내는 중 표시를 푼다. chatAsks 는 그때를 알리는 값이다
  useEffect(() => {
    setSending(false);
  }, [chatAsks]);
  // 이벤트가 끝내 오지 않으면(연결이 끊긴 경우) 화면이 "작업 중"에 갇히지 않게 잠시 뒤에 끈다.
  useEffect(() => {
    if (!sending) return;
    const timer = setTimeout(() => setSending(false), 10_000);
    return () => clearTimeout(timer);
  }, [sending]);

  // 승인으로 스킬이나 하네스가 바뀌면 목록을 다시 읽는다.
  const reloadBoot = useCallback(() => {
    api
      .bootstrap()
      .then(setBoot)
      .catch((e: Error) => setError(e.message));
  }, []);

  const pulse = useCallback((event: RunEvent) => {
    // 방금 일어난 전달만 움직임으로 보여 준다. 다시 불러온 지난 기록은 한꺼번에 깜빡이지 않게 건너뛴다.
    if (event.type !== 'handoff' || Date.now() - event.ts > 5000) return;
    const p: Pulse = {
      id: event.seq,
      edgeId: edgeId(event.from, event.to, event.kind),
      kind: event.kind,
      label: event.artifact,
    };
    setPulses((list) => [...list, p]);
    setTimeout(() => setPulses((list) => list.filter((x) => x.id !== p.id)), 1250);
  }, []);

  const switchMode = (next: Mode) => {
    if (next === mode) return;
    setMode(next);
    setTab(next === 'chat' ? 'chat' : 'timeline');
    setSelected(null);
    setPulses([]);
    setError(null);
  };

  const attachSopStream = (id: string, keepOpen: boolean) => {
    sopStream.current?.();
    sopStreamOpen.current = true;
    sopStream.current = subscribe(
      id,
      (event) => {
        setSopEvents((list) => appendEvent(list, event));
        pulse(event);
      },
      () => {
        sopStreamOpen.current = false;
        setError('서버와의 연결이 끊겼습니다. 실행 기록은 여기까지입니다.');
      },
      keepOpen,
      setProgress,
    );
  };

  const resetSop = () => {
    sopStream.current?.();
    sopStream.current = null;
    sopStreamOpen.current = false;
    setSopEvents([]);
    setPulses([]);
    setRunId(null);
    setError(null);
    setStopRequested(false);
    setRejectReason('');
    setPendingLeave(null);
    setSopArchived(false);
    setTab((t) => (t === 'changes' ? 'timeline' : t));
  };

  const stopSop = async () => {
    if (!runId) return;
    setError(null);
    try {
      await api.stopRun(runId);
      setStopRequested(true);
    } catch (e) {
      setError((e as Error).message);
    }
  };

  const resumeSop = async () => {
    if (!runId) return;
    setError(null);
    try {
      await api.resumeRun(runId);
      setStopRequested(false);
      // 서버가 한동안 끊겨 SSE 가 닫힌 뒤 재개한 경우에도 새 이벤트를 놓치지 않게 다시 구독한다.
      if (!sopStreamOpen.current) {
        attachSopStream(runId, true);
      }
    } catch (e) {
      setError((e as Error).message);
    }
  };

  const changeSop = (id: string) => {
    resetSop();
    setSopId(id);
    setSkipSteps([]);
    // 브리프를 적용해 둔 동안에는 SOP 를 바꿔도 목표는 브리프다.
    setGoal(brief ? assembleBrief(brief) : exampleGoal(boot?.sops ?? [], id));
    setSelected(null);
    if (boot) void applySopHarness(boot.sops.find((s) => s.id === id), boot.harnessPresets, applied);
  };

  const applyBrief = async (value: ProjectBriefValue, harnessPreset: string | null) => {
    setBrief(value);
    setGoal(assembleBrief(value));
    saveDraft(value);
    setBriefOpen(false);
    if (!harnessPreset) return;
    try {
      const generated = await api.generate([harnessPreset], 'standard');
      const name = boot?.harnessPresets.find((p) => p.id === harnessPreset)?.name ?? harnessPreset;
      setApplied({ toml: generated.toml, label: `${name} · 표준`, config: generated.config });
    } catch (e) {
      setError(`하네스 프리셋을 적용하지 못했습니다: ${(e as Error).message}`);
    }
  };

  const clearBrief = () => {
    setBrief(null);
    setGoal(exampleGoal(boot?.sops ?? [], sopId));
    setBriefOpen(false);
  };

  const startSop = async () => {
    if (!sop) return;
    resetSop();
    setTab('timeline');
    try {
      const repo = repoPath.trim() || undefined;
      const reference = sopEngine ? referencePath.trim() || undefined : undefined;
      const skip = skipSteps.filter((id) => sop.steps.some((s) => s.id === id && s.optional));
      const attachments = sopEngine ? await encodeFiles(sopFiles.files) : [];
      const { runId } = await api.startRun(sop.id, goal, applied?.toml, sopEngine || undefined, repo, reference, (sopEngine && sopModel) || undefined, attachments, skip);
      sopFiles.clear();
      setRunId(runId);
      // 끝난 뒤에도 연결을 둔다: 되돌리기, 대화로 이어 가기, 커밋 이벤트가 이어서 온다.
      attachSopStream(runId, true);
    } catch (e) {
      setError((e as Error).message);
    }
  };

  const newChat = () => {
    if (chat) api.stopChat(chat.id).catch(() => {});
    chatStream.current?.();
    chatStream.current = null;
    setChat(null);
    setChatEvents([]);
    setPulses([]);
    setError(null);
    setSelected(null);
    setPendingLeave(null);
    setChatArchived(false);
    setTab((t) => (t === 'changes' ? 'chat' : t));
  };

  /** 지난 실행 목록에서 고른 실행을 연다. 지금 보던 실행은 멈추지 않고 그대로 둔다(목록에서 다시 열 수 있다). */
  const openRun = (picked: RunSummary) => {
    setHistoryOpen(false);
    setPulses([]);
    setSelected(null);
    setError(null);
    setPendingLeave(null);
    if (picked.kind === 'chat') {
      chatStream.current?.();
      setChatEvents([]);
      setChat({ id: picked.id, workspace: picked.workspace, harness: '' });
      setChatArchived(!picked.live);
      chatStream.current = subscribe(
        picked.id,
        (event) => {
          setChatEvents((list) => appendEvent(list, event));
          pulse(event);
        },
        () => setError('서버와의 연결이 끊겼습니다. 새 대화를 시작하세요.'),
        // 대화는 끝나지 않는다. 대화로 이어 간 실행에는 SOP 때의 `run.completed` 가 있어도 닫지 않는다.
        true,
        setProgress,
      );
      setMode('chat');
      setTab('chat');
      return;
    }
    const sopId = picked.sopId ?? '';
    if (!boot?.sops.some((s) => s.id === sopId)) {
      setError(`이 실행의 SOP '${sopId}' 정의가 더 이상 없어 열 수 없습니다. 작업 폴더는 ${picked.workspace} 에 남아 있습니다.`);
      return;
    }
    sopStream.current?.();
    sopStreamOpen.current = false;
    setSopEvents([]);
    setStopRequested(false);
    setRejectReason('');
    latestSop.current = sopId;
    setSopId(sopId);
    // 목표 칸에는 그 실행의 목표를 그대로 보여 준다. 적용해 둔 브리프는 이 실행의 것이 아니므로 뗀다.
    setBrief(null);
    setGoal(picked.goal ?? '');
    // 실제 엔진으로 돌린 실행인지 시뮬레이션인지 표시를 맞춘다.
    const engines = boot?.engines ?? [];
    // 모델을 골라 돌린 실행은 엔진 이름 뒤에 " · 모델" 이 붙어 있다.
    const used = engines.find((e) => e.name === picked.provider || e.id === picked.provider || picked.provider?.startsWith(`${e.name} · `));
    setSopEngine(picked.provider === 'simulated' ? '' : (used?.id ?? engines[0]?.id ?? ''));
    setRunId(picked.id);
    setSopArchived(!picked.live);
    attachSopStream(picked.id, true);
    setMode('sop');
    setTab('timeline');
  };

  /** 완료한 SOP 실행을 같은 작업 폴더에서 대화로 이어 간다. 엔진은 대화 모드에서 고른 엔진이다. */
  const continueAsChat = async () => {
    if (!runId) return;
    setError(null);
    try {
      const created = await api.continueAsChat(runId, engineId, modelId || undefined);
      chatStream.current?.();
      setChatEvents([]);
      setChatArchived(false);
      setChat({ id: created.sessionId, workspace: created.workspace, harness: '' });
      chatStream.current = subscribe(
        created.sessionId,
        (event) => {
          setChatEvents((list) => appendEvent(list, event));
          pulse(event);
        },
        () => setError('서버와의 연결이 끊겼습니다. 새 대화를 시작하세요.'),
        // 대화는 끝나지 않는다. 대화로 이어 간 실행에는 SOP 때의 `run.completed` 가 있어도 닫지 않는다.
        true,
        setProgress,
      );
      // 이 실행은 이제 대화다. SOP 화면은 비운다.
      resetSop();
      setMode('chat');
      setTab('chat');
    } catch (e) {
      setError((e as Error).message);
    }
  };

  /** 작업 폴더를 체크포인트로 되돌린다. 확인은 타임라인의 버튼이 받는다. */
  const restoreTo = async (seq: number) => {
    const id = mode === 'chat' ? chat?.id : runId;
    if (!id) return;
    setError(null);
    try {
      await api.restore(id, seq);
    } catch (e) {
      setError((e as Error).message);
    }
  };

  const sendChat = async (text: string, files: PendingFile[] = []): Promise<boolean> => {
    setError(null);
    setSending(true);
    try {
      let session = chat;
      if (!session) {
        const created = await api.startChat(
          engineId,
          applied?.toml,
          repoPath.trim() || undefined,
          brief ? assembleBrief(brief) : undefined,
          referencePath.trim() || undefined,
          modelId || undefined,
        );
        session = { id: created.sessionId, workspace: created.workspace, harness: created.harness };
        setChat(session);
        chatStream.current = subscribe(
          session.id,
          (event) => {
            setChatEvents((list) => appendEvent(list, event));
            pulse(event);
          },
          () => setError('서버와의 연결이 끊겼습니다. 새 대화를 시작하세요.'),
          true,
          setProgress,
        );
      }
      const attachments = await encodeFiles(files);
      await api.sendMessage(session.id, text, attachments);
      return true;
    } catch (e) {
      setError((e as Error).message);
      setSending(false);
      return false;
    }
    // 서버가 받았다. 그 지시가 화면에 나타날 때까지는 "작업 중"으로 둔다(아래 효과가 끈다).
    // 그러지 않으면 응답과 첫 이벤트 사이에 잠깐 "보내기"로 되돌아갔다가 다시 "중단"으로 바뀐다.
  };

  // 반려 사유. 재개하면 다시 할 단계의 에이전트에게 전달된다.
  const [rejectReason, setRejectReason] = useState('');
  const approve = useCallback(
    (approved: boolean, overrideReason?: string) => {
      if (!runId || !run?.approval) return;
      const reason = (overrideReason ?? rejectReason).trim();
      api
        .approve(runId, run.approval.stepId, approved, approved ? undefined : reason || undefined)
        .then(() => setRejectReason(''))
        .catch((e: Error) => setError(e.message));
    },
    [runId, run?.approval, rejectReason],
  );

  // 알림의 본문: 무엇에 대한 알림인지(SOP 는 목표, 대화는 마지막 지시의 첫 줄)
  const sopSubject = goal.split('\n')[0];
  const streams = useMemo(() => {
    const ask = [...chatEvents].reverse().find((e) => e.type === 'chat.user');
    const chatSubject = ask?.type === 'chat.user' ? ask.text.split('\n')[0] : '대화형 개발';
    return [
      { chat: true, events: chatEvents, subject: chatSubject },
      { chat: false, events: sopEvents, subject: sopSubject },
    ];
  }, [chatEvents, sopEvents, sopSubject]);
  useAttention(streams, run?.approval != null && !sopArchived && mode === 'sop', notify && !boot?.desktop);

  const toggleNotify = async () => {
    if (notify) {
      setNotify(false);
      saveNotifyPref(false);
      return;
    }
    const permission = 'Notification' in window ? await Notification.requestPermission() : 'denied';
    if (permission !== 'granted') {
      setError('브라우저가 알림을 허용하지 않았습니다. 주소창의 사이트 설정에서 알림을 허용한 뒤 다시 켜세요. 탭 제목의 [승인 대기] 표시는 알림 없이도 보입니다.');
      return;
    }
    setNotify(true);
    saveNotifyPref(true);
  };

  if (bootError) {
    return (
      <div className="fatal">
        <b>NexusForge 서버에 연결하지 못했습니다</b>
        <span>{bootError}</span>
        <button type="button" className="btn btn-primary" onClick={() => location.reload()}>
          다시 시도
        </button>
      </div>
    );
  }
  if (!boot || !sop || !run) {
    return <div className="fatal">불러오는 중…</div>;
  }

  const isChat = mode === 'chat';
  const running = run.status === 'running';
  const chatBusy = isChat && !chatArchived && (running || sending);
  const engine = boot.engines.find((e) => e.id === engineId) ?? null;
  /** 엔진을 고르면 그 엔진의 모델 목록이 따라 바뀐다. 모델 목록이 없는 엔진에서는 보이지 않는다. */
  const modelSelect = (of: EngineInfo | null, value: string, onPick: (id: string) => void, disabled: boolean, label: string) =>
    of && of.models.length > 0 ? (
      <select
        className="select"
        value={value}
        onChange={(e) => onPick(e.target.value)}
        disabled={disabled}
        aria-label={label}
        title={of.models.find((m) => m.id === value)?.description ?? '이 엔진의 CLI 에 설정된 기본 모델을 씁니다.'}
      >
        <option value="">기본 모델</option>
        {of.models.map((m) => (
          <option key={m.id} value={m.id} title={m.description ?? undefined}>
            {m.name}
          </option>
        ))}
      </select>
    ) : null;
  const usedSkills = new Set(sop.steps.flatMap((s) => s.skills));
  const selectedRole = sop.roles.find((r) => r.id === selected) ?? null;
  const done = sop.steps.filter((s) => run.steps[s.id] === 'done' || run.steps[s.id] === 'skipped').length;
  const turns = chatEvents.filter((e) => e.type === 'chat.user').length;
  const sandboxDown = sandbox !== null && !sandbox.ready;
  const chatBlocked = chatArchived
    ? '지난 대화를 읽기 전용으로 열었습니다. 기록과 파일을 볼 수 있고 저장소 변경은 커밋할 수 있지만, 이어서 지시할 수는 없습니다. 새로 시작하려면 "새 대화"를 누르세요.'
    : !engine
    ? 'engines.toml 에 등록된 AI 엔진이 없습니다.'
    : !engine.available
      ? `${engine.name} CLI 가 설치돼 있지 않습니다. ${engine.loginHint ?? ''}`
      : sandboxDown
        ? `샌드박스를 쓸 수 없습니다. ${sandbox.detail}`
        : !chat && repoCheck?.state === 'bad'
          ? `저장소 경로를 확인하세요. ${repoCheck.error}`
          : !chat && referenceCheck?.state === 'bad'
            ? `참조 문서 폴더를 확인하세요. ${referenceCheck.error}`
            : null;
  const sandboxBadge = !sandbox ? (
    <span className="badge-sandbox" role="status">
      샌드박스 확인 중…
    </span>
  ) : (
    <span className={`badge-sandbox ${!sandbox.ready ? 'is-down' : sandbox.runtime === 'docker' ? 'is-docker' : 'is-host'}`} title={sandbox.detail}>
      {!sandbox.ready
        ? 'Docker 샌드박스 사용 불가'
        : sandbox.runtime === 'docker'
          ? `Docker 샌드박스 · ${sandbox.image} · 네트워크 ${sandbox.network === 'none' ? '차단' : sandbox.network}`
          : '호스트 실행 · 격리 없음'}
      {sandbox.problem === 'image' && !sandbox.definition && (
        <button type="button" onClick={pullImage} disabled={pulling}>
          {pulling ? '받는 중…' : '이미지 받기'}
        </button>
      )}
      {sandbox.definition && (sandbox.problem === 'image' || sandbox.outdated || building) && (
        <button type="button"
          onClick={buildImage}
          disabled={building}
          title={`${sandbox.definition.description}\n정의: templates/images/${sandbox.definition.id}. 빌드할 때만 네트워크로 도구와 패키지를 받고, 몇 분 걸린다.`}
        >
          {building ? '만드는 중…' : sandbox.outdated ? '정의가 바뀜 · 다시 만들기' : '이미지 만들기'}
        </button>
      )}
      {sandbox.build && sandbox.build.state !== 'done' && (sandbox.build.state === 'running' || !sandbox.ready) && (
        <span className={`build-log${sandbox.build.state === 'failed' ? ' is-bad' : ''}`} title={sandbox.build.log.slice(-20).join('\n')}>
          {sandbox.build.state === 'failed'
            ? (sandbox.build.error ?? '이미지를 만들지 못했습니다')
            : (sandbox.build.log[sandbox.build.log.length - 1] ?? '시작하는 중…')}
        </span>
      )}
      {!sandbox.ready && (
        <button type="button" onClick={recheckSandbox} disabled={checkingSandbox} title="Docker 를 켰거나 이미지를 받았으면 눌러서 다시 확인합니다.">
          {checkingSandbox ? '확인 중…' : '다시 확인'}
        </button>
      )}
    </span>
  );
  // 저장소를 연결한 실행에만 변경 탭이 생긴다. 여기서 변경을 확인하고 브랜치에 커밋한다.
  const changesTab: { id: Tab; label: string; count?: number }[] = run.repo
    ? [{ id: 'changes', label: '변경', count: run.commits.length || undefined }]
    : [];
  const tabs: { id: Tab; label: string; count?: number }[] = isChat
    ? [
        { id: 'chat', label: '대화', count: turns || undefined },
        { id: 'files', label: '파일' },
        ...changesTab,
        { id: 'timeline', label: '타임라인', count: events.length || undefined },
        { id: 'skills', label: '스킬', count: boot.skills.length },
        { id: 'memory', label: '메모리' },
        { id: 'harness', label: '하네스' },
      ]
    : [
        { id: 'timeline', label: '타임라인', count: events.length || undefined },
        { id: 'files', label: '산출물' },
        ...changesTab,
        { id: 'harness', label: '하네스' },
        { id: 'skills', label: '스킬', count: boot.skills.length },
      ];
  const activeRunId = isChat ? (chat?.id ?? null) : runId;
  // 커밋 메시지의 기본값: SOP 는 목표, 대화는 첫 지시의 첫 줄.
  const firstAsk = chatEvents.find((e) => e.type === 'chat.user');
  const commitDefault = clipLine(isChat ? (firstAsk?.type === 'chat.user' ? firstAsk.text : '') : goal, 72);
  const repoBadge = run.repo && (
    <span className="badge-repo" title={`${run.repo.source} 의 ${run.repo.base.slice(0, 12)} 에서 가져온 작업 폴더입니다. 결과는 ${run.repo.branch} 브랜치로 돌려보냅니다.`}>
      기존 저장소 · {run.repo.baseBranch ?? run.repo.base.slice(0, 8)} → {run.repo.branch}
    </span>
  );
  const repoInputLocked = isChat ? chat !== null : running;
  const repoInput = (
    <div className="repo-field">
      <input
        className="goal repo-input"
        value={repoPath}
        onChange={(e) => setRepoPath(e.target.value)}
        placeholder="기존 저장소 경로 (선택)"
        title="이 PC 의 git 저장소 경로를 적거나 찾아보기로 고르면, 그 저장소의 현재 커밋을 작업 폴더로 가져옵니다. 비워 두면 빈 폴더에서 시작합니다."
        aria-label="기존 저장소 경로"
        disabled={repoInputLocked}
      />
      <button type="button"
        className="btn"
        onClick={() => setFolderOpen(true)}
        disabled={repoInputLocked}
        title="이 PC 의 폴더를 둘러보고 저장소를 고릅니다."
        aria-label="저장소 폴더 찾아보기"
      >
        <FolderIcon />
      </button>
    </div>
  );
  const referenceInput = (
    <ReferenceField value={referencePath} onChange={setReferencePath} onBrowse={() => setReferenceFolderOpen(true)} disabled={repoInputLocked} />
  );
  const referenceBadge = repoInputLocked ? null : <ReferenceBadge result={referenceCheck} simulated={referenceSimulated} path={referencePath} />;
  // 대화가 시작된 뒤에는 그 대화에 묶인 엔진과 하네스를 바꿀 수 없다.
  const locked = isChat ? chat !== null : running;
  const repoBad = !locked && repoCheck?.state === 'bad';
  // 쓸 수 없는 참조 문서 폴더로는 시작하지 않는다. 칸을 비우거나 고치면 풀린다.
  const referenceBad = !locked && referenceCheck?.state === 'bad';
  // 저장소에서 감지한 스택과 지금 하네스가 다를 수 있다. 사용자가 직접 고른 하네스가 없을 때만 권한다.
  const suggestHarness =
    repoCheck?.state === 'ok' &&
    repoCheck.presets.length > 0 &&
    applied?.fromRepo !== repoCheck.path &&
    (applied === null || applied.fromSop !== undefined || applied.fromRepo !== undefined);
  const repoCheckBadge =
    !locked && repoCheck ? (
      repoCheck.state === 'checking' ? (
        <span className="badge-repo is-checking">저장소 확인 중…</span>
      ) : repoCheck.state === 'bad' ? (
        <span className="badge-repo is-bad" title={repoCheck.error} role="status">
          저장소를 쓸 수 없습니다 · {repoCheck.error}
        </span>
      ) : (
        <span
          className="badge-repo"
          role="status"
          title={`${repoCheck.repo.source} 의 ${repoCheck.repo.base.slice(0, 12)} 을(를) 작업 폴더로 가져옵니다. 원본은 건드리지 않습니다.`}
        >
          저장소 확인됨 · {repoCheck.repo.baseBranch ?? repoCheck.repo.base.slice(0, 8)}
          {repoCheck.repo.dirty > 0 && ` · 커밋 안 된 변경 ${repoCheck.repo.dirty}개는 제외`}
          {repoCheck.stacks.length > 0 && ` · ${repoCheck.stacks.join(', ')}`}
          {suggestHarness && (
            <button type="button" onClick={() => applyRepoHarness(repoCheck)} title="이 저장소의 스택에 맞는 하네스 프리셋을 표준 수준으로 적용합니다.">
              맞는 하네스 적용
            </button>
          )}
        </span>
      )
    ) : null;

  /** 커밋하지 않은 변경이 있는 실행을 떠나기 전에 확인을 받는다. 변경이 없으면 바로 진행한다. */
  const leave = async (label: string, go: () => void) => {
    if (!run.repo || !activeRunId) return go();
    try {
      const { changes } = await api.changes(activeRunId);
      if (changes.files.length === 0) return go();
      setPendingLeave({ label, count: changes.files.length, go });
    } catch {
      go();
    }
  };

  return (
    <div className="app">
      <header className="topbar">
        {/* 첫 줄: 어디에 있는지(모드)와 가끔 쓰는 도구. 둘째 줄: 이번 실행을 정하는 칸과 실행 버튼. */}
        <div className="topbar-row">
        <div className="brand">
          <svg viewBox="0 0 28 28" width="26" height="26" aria-hidden>
            <defs>
              <linearGradient id="lg" x1="0" y1="0" x2="1" y2="1">
                <stop offset="0" stopColor="#ffb36b" />
                <stop offset="1" stopColor="#ff6a3d" />
              </linearGradient>
            </defs>
            <path d="M14 2 25 8v12l-11 6L3 20V8z" fill="none" stroke="url(#lg)" strokeWidth="1.8" />
            <circle cx="14" cy="14" r="3" fill="url(#lg)" />
            <path d="M14 11V5M16.6 15.5l5.2 3M11.4 15.5l-5.2 3" stroke="url(#lg)" strokeWidth="1.6" strokeLinecap="round" />
          </svg>
          <div>
            <b>NexusForge</b>
            <span>Studio</span>
          </div>
        </div>

        <div className="mode" role="tablist" aria-label="모드">
          <button type="button" role="tab" aria-selected={isChat} className={isChat ? 'is-on' : ''} onClick={() => switchMode('chat')} disabled={!interactiveSop}>
            대화형 개발
          </button>
          <button type="button" role="tab" aria-selected={!isChat} className={!isChat ? 'is-on' : ''} onClick={() => switchMode('sop')}>
            SOP 실행
          </button>
        </div>

        <div className="topbar-tools">
        <button type="button"
          className={`btn harness-btn${brief ? ' is-applied' : ''}`}
          onClick={() => setBriefOpen(true)}
          disabled={locked}
          title={
            isChat && chat
              ? '프로젝트 브리프는 대화를 시작할 때 정해집니다. 바꾸려면 새 대화를 시작하세요.'
              : 'PRD, design stack, 아키텍처, 코딩 규칙을 업종·아키텍처·언어 템플릿으로 작성합니다.'
          }
        >
          {!isChat && !running && <FlowBadge n={3} inline />}
          <span>프로젝트 설정</span>
          {brief && <small>{brief.summary}</small>}
        </button>
        <button type="button"
          className={`btn harness-btn${applied ? ' is-applied' : ''}`}
          onClick={() => setGeneratorOpen(true)}
          disabled={locked}
          title={isChat && chat ? '하네스는 대화를 시작할 때 정해집니다. 바꾸려면 새 대화를 시작하세요.' : undefined}
        >
          {!isChat && !running && <FlowBadge n={5} inline />}
          <span>하네스 생성기</span>
          {applied && <small>{applied.label}</small>}
        </button>
        {applied && !locked && (
          <button type="button" className="btn btn-ghost" onClick={() => setApplied(null)} title="프로젝트 harness.toml 로 되돌리기">
            해제
          </button>
        )}

        <button type="button" className="btn" onClick={() => setHistoryOpen(true)} title="지난 대화와 SOP 실행을 다시 엽니다. 기록과 파일을 보고, 저장소 변경을 커밋할 수 있습니다.">
          지난 실행
        </button>
        <button type="button" className="btn" onClick={() => setInsightsOpen(true)} title="실행 기록의 실패 패턴에서 스킬·하네스 개선안을 제안받습니다">
          개선 제안
        </button>

        <button type="button" className="btn" onClick={() => setStatsOpen(true)} title="첫 검증 통과율, 자가 수정 성공률, 단계별 소요, 엔진 호출 통계를 봅니다.">
          통계
        </button>
        <button type="button" className="btn" onClick={() => setEnginesOpen(true)} title="엔진 CLI 설치·로그인을 점검하고, 고를 수 있는 모델을 추가합니다.">
          엔진 점검
        </button>
        <button type="button"
          className={`btn${boot.remote?.enabled ? ' is-applied' : ''}`}
          onClick={() => setRemoteOpen(true)}
          title={boot.remote?.enabled ? `팀원이 MCP 클라이언트로 붙는 원격 접속이 켜져 있습니다: ${boot.remote.mcpUrl ?? ''}` : '팀원이 MCP 클라이언트로 붙는 원격 접속(remote.toml)을 켜는 방법과 팀원 계정을 봅니다.'}
        >
          원격 접속
        </button>
        {!boot.desktop && (
          <button type="button"
            className={`btn${notify ? ' is-applied' : ''}`}
            onClick={() => void toggleNotify()}
            aria-pressed={notify}
            title={notify ? '다른 창을 보는 동안 승인 대기·완료·실패를 브라우저 알림으로 알립니다. 눌러서 끕니다.' : '다른 창을 보는 동안 승인 대기·완료·실패를 브라우저 알림으로 알립니다.'}
          >
            {notify ? '알림 켜짐' : '알림 켜기'}
          </button>
        )}
        <ThemeToggle />
        </div>
        </div>
        <div className="topbar-row topbar-setup">
        {isChat ? (
          <>
            <div className="engine-group">
            <select
              className="select"
              value={engineId}
              onChange={(e) => {
                setEngineId(e.target.value);
                setModelId('');
              }}
              disabled={locked}
              aria-label="AI 엔진 선택"
            >
              {boot.engines.map((e) => (
                <option key={e.id} value={e.id}>
                  {e.name}
                  {e.available ? '' : ' (미설치)'}
                </option>
              ))}
            </select>
            {modelSelect(engine, modelId, setModelId, locked, 'AI 모델 선택')}
            </div>
            {repoInput}
            {referenceInput}
            <div className="workspace" title={chat?.workspace}>
              {chat ? (
                <>
                  <span>격리 작업 폴더</span>
                  <code>{chat.workspace}</code>
                </>
              ) : (
                <span>첫 지시를 보내면 이 대화만의 격리 작업 폴더가 만들어집니다</span>
              )}
            </div>
          </>
        ) : (
          <>
            {!running && <FlowBadge n={2} />}
            <div className="engine-group">
            <select
              className="select"
              value={sopEngine}
              onChange={(e) => {
                const next = e.target.value;
                void leave('엔진 변경', () => {
                  resetSop();
                  setSopEngine(next);
                  setSopModel('');
                });
              }}
              disabled={running}
              aria-label="SOP AI 엔진 선택"
            >
              <option value="">시뮬레이션 에이전트</option>
              {boot.engines.map((e) => <option key={e.id} value={e.id} disabled={!e.available}>{e.name}{e.available ? '' : ' (미설치)'}</option>)}
            </select>
            {modelSelect(
              boot.engines.find((e) => e.id === sopEngine) ?? null,
              sopModel,
              (next) => void leave('모델 변경', () => {
                resetSop();
                setSopModel(next);
              }),
              running,
              'SOP AI 모델 선택',
            )}
            </div>
            {!running && <FlowBadge n={1} />}
            <select
              className="select"
              value={sopId}
              onChange={(e) => {
                const next = e.target.value;
                void leave('SOP 변경', () => changeSop(next));
              }}
              disabled={running}
              aria-label="SOP 선택"
            >
              {boot.sops
                .filter((s) => !s.interactive)
                .map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.name}
                  </option>
                ))}
            </select>
            {!running && <FlowBadge n={3} />}
            <input
              className="goal"
              value={brief ? brief.summary : firstLine(goal)}
              onChange={(e) => !brief && setGoal(e.target.value)}
              onKeyDown={(e) => e.key === 'Enter' && !e.nativeEvent.isComposing && !running && goal.trim() && !repoBad && !referenceBad && void leave('새로 실행', startSop)}
              placeholder="무엇을 만들까요? 한 문장으로 적거나, 프로젝트 설정에서 템플릿으로 작성하세요"
              disabled={running}
              readOnly={brief !== null}
              onClick={() => brief && !running && setBriefOpen(true)}
              title={brief ? '프로젝트 설정에서 작성한 브리프가 목표로 전달됩니다. 눌러서 고칩니다.' : undefined}
              aria-label="목표"
            />
            <button
              type="button"
              className="btn goal-ai"
              onClick={() => {
                setBriefAuto(brief ? brief.summary : firstLine(goal).trim());
                setBriefOpen(true);
              }}
              disabled={running || !(brief ? brief.summary : goal).trim() || !boot.engines.some((e) => e.available)}
              title="이 한 줄을 한 줄 요약으로 삼아, AI 가 PRD·스택·구조·코딩 규칙 초안을 씁니다. 프로젝트 설정에서 확인하고 고친 뒤 적용합니다."
              aria-label="AI 로 나머지 채우기"
            >
              ✦ AI
            </button>
            {!running && <FlowBadge n={4} />}
            {repoInput}
            {referenceInput}
            <input
              ref={sopPicker}
              type="file"
              multiple
              hidden
              aria-label="목표에 붙일 자료 파일"
              onChange={(e) => {
                void sopFiles.attach([...(e.target.files ?? [])]);
                e.target.value = '';
              }}
            />
            <button type="button"
              className={`btn${sopFiles.files.length > 0 ? ' is-applied' : ''}`}
              onClick={() => sopPicker.current?.click()}
              disabled={running || !sopEngine}
              title={sopEngine ? '화면 시안(이미지), 기획서(PDF), 글 파일을 목표에 붙입니다. 모든 단계의 에이전트가 함께 봅니다.' : '시뮬레이션 에이전트는 자료를 보지 않습니다. AI 엔진을 고르세요.'}
              aria-label="목표에 자료 붙이기"
            >
              자료{sopFiles.files.length > 0 ? ` ${sopFiles.files.length}` : ''}
            </button>
          </>
        )}

        <div className="topbar-run">
        {isChat ? (
          <button type="button" className="btn run-btn" onClick={() => void leave('새 대화 시작', newChat)} disabled={!chat}>
            새 대화
          </button>
        ) : (
          <>
            {running && (
              <button type="button" className="btn run-btn" onClick={stopSop} disabled={stopRequested}
                title="진행 중인 엔진 호출이나 승인 대기를 끊고 멈춥니다. 끝내지 못한 단계는 재개할 때 다시 합니다.">
                {stopRequested ? '멈추는 중…' : '중단'}
              </button>
            )}
            {!sopArchived && (run.status === 'stopped' || (run.status === 'failed' && runId)) && (
              <button type="button" className="btn btn-primary run-btn" onClick={resumeSop} disabled={sandboxDown}
                title={run.status === 'failed'
                  ? '실패한 단계부터 같은 작업 폴더에서 다시 실행합니다. 승인 반려·완료 조건 미달이면 앞 작업 단계부터 다시 합니다.'
                  : '같은 작업 폴더에서 끝내지 못한 단계부터 이어서 실행합니다.'}>
                {run.status === 'failed' ? '실패한 단계부터 다시' : '재개'}
              </button>
            )}
            <button type="button"
              className={`btn run-btn${run.status === 'stopped' || run.status === 'failed' ? '' : ' btn-primary'}`}
              onClick={() => void leave('새로 실행', startSop)}
              disabled={running || !goal.trim() || sandboxDown || repoBad || referenceBad}
              title={
                sandboxDown
                  ? sandbox.detail
                  : repoBad && repoCheck?.state === 'bad'
                    ? `저장소 경로를 확인하세요. ${repoCheck.error}`
                    : referenceBad && referenceCheck?.state === 'bad'
                      ? `참조 문서 폴더를 확인하세요. ${referenceCheck.error}`
                      : undefined
              }
            >
              {!running && <FlowBadge n={6} inline />}
              {running ? '실행 중…' : events.length > 0 ? '새로 실행' : '실행'}
            </button>
          </>
        )}
        </div>
        </div>
        {!isChat && (sopFiles.files.length > 0 || sopFiles.error) && (
          <div className="topbar-row sop-files">
            <PendingFiles files={sopFiles.files} onRemove={sopFiles.remove} disabled={running} />
            {sopFiles.error && <p className="composer-error" role="alert">{sopFiles.error}</p>}
          </div>
        )}
      </header>

      <div className="stepper">
        <ElapsedTime events={events} interactive={isChat} frozen={archived} />
        {!archived && <CallStatus call={run.call} progress={progress} />}
        {run.engine && <EngineBadge engine={run.engine} />}
        {run.requestedBy && (
          <span className="badge-remote" title={`팀원 ${run.requestedBy.name}(${run.requestedBy.accountId}) 이 원격(MCP)으로 시작한 실행입니다. 승인은 그 팀원이 승인 페이지에서 하거나, 이 PC 에서 할 수 있습니다.`}>
            원격 · {run.requestedBy.name}
          </span>
        )}
        {archived && (
          <span className="badge-archived" role="status" title="실행 설정이 남아 있지 않아(또는 그 엔진을 쓸 수 없어) 이어 갈 수 없는 지난 실행입니다. 기록과 파일을 볼 수 있고 저장소 변경은 커밋할 수 있지만, 이어서 실행하거나 지시할 수는 없습니다.">
            지난 실행 · 읽기 전용
          </span>
        )}
        {isChat ? (
          <>
            <span className="badge-real" title="선택한 AI 엔진을 구독 계정으로 호출합니다. 엔진에는 도구가 없고, 모든 행동은 하네스를 거쳐 격리 작업 폴더에서 수행됩니다.">
              실제 AI 엔진 · 실제 하네스
            </span>
            {sandboxBadge}
            {repoBadge}
            {repoCheckBadge}
            {referenceBadge}
            <p className="mode-note">{engine?.description ?? sop.description}</p>
            <span className={`run-status rs-${chatBusy ? 'running' : 'idle'}`}>{chatBusy ? '작업 중' : turns > 0 ? `지시 ${turns}건` : '대기'}</span>
          </>
        ) : (
          <>
            <span className={sopEngine ? 'badge-real' : 'badge-sim'} title={sopEngine ? '각 역할이 실제 AI 엔진을 호출하고 모든 행동은 하네스를 거칩니다.' : 'LLM 을 호출하지 않고 대본대로 행동합니다. 하네스 판정은 실제입니다.'}>
              {sopEngine ? '실제 AI 역할자 · 실제 하네스' : '시뮬레이션 에이전트 · 실제 하네스'}
            </span>
            {sandboxBadge}
            {run.repo ? repoBadge : repoCheckBadge}
            {referenceBadge}
            <ol>
              {sop.steps.map((s, i) => {
                const excluded = skipSteps.includes(s.id);
                const roleInfo = sop.roles.find((r) => r.id === s.role);
                const notes = [
                  roleInfo?.name,
                  s.gate === 'review' ? `리뷰 게이트 · P1 이면 재작업(최대 ${s.max_rounds ?? 2}번)` : null,
                  roleInfo?.access === 'read' || s.gate === 'review' ? '읽기 전용' : null,
                  s.parallel ? `병렬 묶음 '${s.parallel}'` : null,
                  s.when ? `바뀐 파일이 ${s.when.changed.join(', ')} 에 맞을 때만` : null,
                  run.skipped[s.id] ? `건너뜀: ${run.skipped[s.id]}` : null,
                  s.optional && !running ? (excluded ? '눌러서 다시 넣습니다' : '눌러서 다음 실행에서 뺍니다') : null,
                ].filter(Boolean);
                const status = excluded && !running && events.length === 0 ? 'excluded' : run.steps[s.id];
                const mark = s.gate === 'review' ? '◇' : s.parallel ? '∥' : null;
                const toggle = () =>
                  setSkipSteps((list) => (list.includes(s.id) ? list.filter((id) => id !== s.id) : [...list, s.id]));
                return (
                  <li key={s.id} className={`st-${status}${s.parallel ? ' st-par' : ''}`} title={notes.join('\n')}>
                    <i>{i + 1}</i>
                    <span>
                      {mark && <em className="st-mark">{mark}</em>}
                      {s.title}
                    </span>
                    {s.optional && !running && (
                      <button
                        type="button"
                        className={`st-toggle${excluded ? ' is-off' : ''}`}
                        onClick={toggle}
                        aria-pressed={!excluded}
                        aria-label={`${s.title} 단계 ${excluded ? '다시 넣기' : '빼기'}`}
                      >
                        {excluded ? '뺌' : '포함'}
                      </button>
                    )}
                  </li>
                );
              })}
            </ol>
            <span className={`run-status rs-${run.status}`}>
              {run.status === 'idle' && '대기'}
              {run.status === 'running' && (run.approval ? '승인 대기' : `진행 ${done}/${sop.steps.length}`)}
              {run.status === 'completed' && '완료'}
              {run.status === 'failed' && '실패'}
              {run.status === 'stopped' && (sopArchived ? '끝나지 않고 중단됨' : '멈춤')}
            </span>
          </>
        )}
      </div>

      <main className={`main${isChat ? ' main-chat' : ''}`}>
        <section className="canvas">
          <div className="canvas-tabs" role="tablist" aria-label="왼쪽 영역">
            <button type="button" role="tab" aria-selected={canvasTab === 'graph'} className={canvasTab === 'graph' ? 'is-on' : ''} onClick={() => setCanvasTab('graph')}>
              역할 그래프
            </button>
            <button type="button" role="tab" aria-selected={canvasTab === 'preview'} className={canvasTab === 'preview' ? 'is-on' : ''} onClick={() => setCanvasTab('preview')}>
              미리보기
            </button>
            {designStep && <button type="button" role="tab" aria-selected={canvasTab === 'design'} className={canvasTab === 'design' ? 'is-on' : ''} onClick={() => setCanvasTab('design')}>
              설계 시안
            </button>}
          </div>
          {canvasTab === 'preview' && <Preview runId={activeRunId} version={fileVersion} />}
          {canvasTab === 'design' && activeRunId && run.approval && designStep && (
            <DesignReview key={`${activeRunId}:${designStep}`} runId={activeRunId} previews={run.approval.designPreviews} version={fileVersion} />
          )}
          <Graph
            key={sop.id}
            sop={sop}
            run={run}
            pulses={pulses}
            usedEdges={usedEdges}
            selected={selected}
            onSelect={setSelected}
            onApprove={approve}
            onReview={designStep ? () => { setCanvasTab('design'); setTab('timeline'); } : undefined}
          />
          <div className="legend">
            <span><i className="lg-artifact" />{isChat ? '지시 · 응답' : '산출물 전달'}</span>
            <span><i className="lg-verify" />검증 요청</span>
            <span><i className="lg-feedback" />진단 반환</span>
          </div>
          {pendingLeave && (
            <div className="banner banner-warn banner-ask" role="alertdialog" aria-label="커밋하지 않은 변경">
              <span>
                커밋하지 않은 변경이 {pendingLeave.count}개 있습니다. 지금 떠나도 작업 폴더는 남고, "지난 실행"에서 다시 열어 커밋할 수 있습니다.
              </span>
              <div>
                <button type="button"
                  className="btn btn-primary"
                  onClick={() => {
                    setTab('changes');
                    setPendingLeave(null);
                  }}
                >
                  변경 보기
                </button>
                <button type="button"
                  className="btn"
                  onClick={() => {
                    const go = pendingLeave.go;
                    setPendingLeave(null);
                    go();
                  }}
                >
                  두고 {pendingLeave.label}
                </button>
                <button type="button" className="btn btn-ghost" onClick={() => setPendingLeave(null)}>
                  취소
                </button>
              </div>
            </div>
          )}
          {!pendingLeave && (error || (!isChat && run.failReason)) && (
            <div className="banner banner-bad" role="alert">
              <span>{error ?? run.failReason}</span>
              {error && (
                <button type="button" className="banner-close" onClick={() => setError(null)} aria-label="오류 알림 닫기" title="닫기">
                  ×
                </button>
              )}
            </div>
          )}
          {!pendingLeave && !isChat && run.status === 'completed' && (
            <div className="banner banner-ok">
              <span>완료 조건을 충족해 실행을 마쳤습니다</span>
              {!sopArchived && runId && (
                <button type="button"
                  className="btn"
                  onClick={() => void continueAsChat()}
                  disabled={!engine?.available}
                  title={`같은 작업 폴더${run.repo ? '와 결과 브랜치' : ''}에서 ${engine?.name ?? 'AI 엔진'}과 대화로 세부 수정을 이어 갑니다. 이 실행은 대화가 되고, SOP 로 되돌릴 수는 없습니다.`}
                >
                  이 작업 폴더에서 대화 이어가기
                </button>
              )}
            </div>
          )}
          {!pendingLeave && !isChat && !error && !sopArchived && run.status === 'stopped' && (
            <div className="banner banner-warn">
              실행을 멈췄습니다{run.stoppedAt ? ` · 재개하면 '${sop.steps.find((s) => s.id === run.stoppedAt)?.title ?? run.stoppedAt}' 단계부터 다시 합니다` : ''}
            </div>
          )}
        </section>

        <aside className="side">
          <div className="tabs" role="tablist" aria-label="실행 정보">
            {tabs.map((t) => (
              <button type="button" key={t.id} role="tab" aria-selected={tab === t.id} className={tab === t.id ? 'is-on' : ''} onClick={() => setTab(t.id)}>
                {t.id === 'changes' && !isChat && <FlowBadge n={8} inline />}
                {t.label}
                {t.count !== undefined && <small>{t.count}</small>}
              </button>
            ))}
          </div>

          {tab === 'chat' && isChat && (
            <Chat
              sop={sop}
              events={chatPart(chatEvents)}
              busy={chatBusy}
              engineName={engine?.name ?? 'AI 엔진'}
              blocked={chatBlocked}
              mediaKinds={engine?.attachments ?? []}
              attachmentUrl={chat ? (name) => api.attachmentUrl(chat.id, name) : null}
              onSend={sendChat}
              onStop={() => chat && api.stopChat(chat.id).catch((e: Error) => setError(e.message))}
            />
          )}
          {tab === 'files' && <Files key={activeRunId ?? ''} runId={activeRunId} version={fileVersion} request={fileRequest} onExport={() => setExportOpen(true)} />}
          {tab === 'changes' && run.repo && activeRunId && (
            <Changes
              key={activeRunId}
              runId={activeRunId}
              version={fileVersion * 1000 + run.commits.length}
              busy={isChat ? chatBusy : running}
              defaultMessage={commitDefault}
              commits={run.commits}
              reviews={isChat ? [] : run.reviews}
            />
          )}
          {tab === 'timeline' && (
            <>
              {selectedRole && (
                <div className="role-card">
                  <div>
                    <b>{selectedRole.name}</b>
                    <span>{selectedRole.description ?? selectedRole.title}</span>
                  </div>
                  <button type="button" className="btn btn-ghost" onClick={() => setSelected(null)}>
                    전체 보기
                  </button>
                </div>
              )}
              {run.approval && runId && (
                <ApprovalCard
                  runId={runId}
                  approval={run.approval}
                  onReview={designStep ? () => setCanvasTab('design') : undefined}
                  reason={rejectReason}
                  onReason={setRejectReason}
                  onApprove={(ok) => approve(ok)}
                  onOpen={(path) => {
                    setFileRequest((r) => ({ path, n: (r?.n ?? 0) + 1 }));
                    setTab('files');
                  }}
                />
              )}
              <Timeline
                sop={sop}
                events={events}
                filterRole={selected}
                restorer={activeRunId ? { busy: isChat ? chatBusy : running, restore: restoreTo } : undefined}
              />
            </>
          )}
          {tab === 'harness' && (
            <HarnessSummary
              config={runConfig?.harness ?? applied?.config ?? boot.harness}
              source={
                runConfig
                  ? `이 ${isChat ? '대화를' : '실행을'} 시작할 때 고정한 하네스입니다(${runConfig.harnessName === 'project' ? '프로젝트 harness.toml' : '하네스 생성기 설정'} · 설정 버전 ${runConfig.hash}). 서버를 다시 시작해도 이 규칙 그대로 이어집니다.`
                  : applied
                  ? `하네스 생성기로 만든 설정(${applied.label})입니다. ${isChat ? '새 대화' : '다음 실행'}부터 이 규칙이 적용됩니다.`
                  : '프로젝트의 harness.toml 입니다. 에이전트의 모든 명령과 파일 쓰기가 이 규칙을 통과해야 실행됩니다.'
              }
            />
          )}
          {tab === 'skills' && <SkillList skills={boot.skills} used={usedSkills} loaded={run.loadedSkills} />}
          {tab === 'memory' && isChat && <Memory version={memoryVersion} runId={chat?.id ?? null} repoPath={repoPath} />}
        </aside>
      </main>

      {insightsOpen && (
        <Insights
          engines={boot.engines}
          defaultEngine={engineId}
          onClose={() => setInsightsOpen(false)}
          onApplied={reloadBoot}
        />
      )}
      {folderOpen && (
        <FolderPicker
          title="저장소 폴더 고르기"
          initial={repoPath}
          wantRepo
          onPick={(path) => {
            setRepoPath(path);
            setFolderOpen(false);
          }}
          onClose={() => setFolderOpen(false)}
        />
      )}
      {referenceFolderOpen && (
        <FolderPicker
          title="참조 문서 폴더 고르기"
          initial={referencePath}
          wantRepo={false}
          onPick={(path) => {
            setReferencePath(path);
            setReferenceFolderOpen(false);
          }}
          onClose={() => setReferenceFolderOpen(false)}
        />
      )}
      {remoteOpen && <RemoteAccess onClose={() => setRemoteOpen(false)} />}
      {enginesOpen && <EngineManager engines={boot.engines} onChanged={reloadBoot} onClose={() => setEnginesOpen(false)} />}
      {statsOpen && <Dashboard onClose={() => setStatsOpen(false)} />}
      {exportOpen && activeRunId && (
        <FolderPicker
          title="내보낼 폴더 고르기"
          initial=""
          wantRepo={false}
          onPick={(path) => {
            setExportOpen(false);
            api
              .exportTo(activeRunId, path)
              .then((r) => {
                setError(null);
                setExported(r.path);
              })
              .catch((e: Error) => setError(e.message));
          }}
          onClose={() => setExportOpen(false)}
        />
      )}
      {exported && (
        <div className="toast" role="status">
          <span>
            내보냈습니다: <code>{exported}</code>
          </span>
          <button type="button" className="banner-close" onClick={() => setExported(null)} aria-label="알림 닫기">
            ×
          </button>
        </div>
      )}
      {historyOpen && (
        <History sops={boot.sops} currentId={activeRunId} openIds={[chat?.id, runId].filter((id): id is string => !!id)} onOpen={openRun} onClose={() => setHistoryOpen(false)} />
      )}
      {briefOpen && (
        <ProjectBrief
          templates={boot.briefTemplates}
          presets={boot.harnessPresets}
          engines={boot.engines}
          defaultEngine={isChat ? engineId : sopEngine || engineId}
          folder={repoPath}
          initial={briefAuto !== null && !brief ? { ...emptyBrief(), summary: briefAuto, edited: ['summary'] } : (brief ?? savedDraft)}
          autoDraft={briefAuto !== null}
          restored={brief === null && savedDraft !== null}
          onApply={applyBrief}
          onClear={brief ? clearBrief : undefined}
          onClose={() => {
            setBriefOpen(false);
            setBriefAuto(null);
          }}
        />
      )}
      {generatorOpen && (
        <HarnessGenerator
          presets={boot.harnessPresets}
          onClose={() => setGeneratorOpen(false)}
          onApply={(h) => {
            setApplied(h);
            setGeneratorOpen(false);
          }}
        />
      )}
    </div>
  );
}
