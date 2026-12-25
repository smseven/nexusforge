import type {
  ApprovalReview,
  Bootstrap,
  BriefFile,
  CallProgress,
  Dashboard,
  EngineCheck,
  Committed,
  FolderListing,
  Generated,
  InsightStats,
  MemoryEntry,
  PreviewInfo,
  Proposal,
  ReferenceCheck,
  RemoteOverview,
  RemoteRole,
  RepoChanges,
  RepoLink,
  RunConfig,
  RunEvent,
  RunSummary,
  SandboxStatus,
  WorkspaceFile,
} from './types';

// 정적 빌드에서는 같은 출처(Rust 서버)를, next dev 에서는 .env.development 의 주소를 쓴다.
const BASE = process.env.NEXT_PUBLIC_API ?? '';

/** 409 와 함께 돌아온 본문의 표시(예: `exists`)를 읽을 수 있게 붙여 둔다. */
export class ApiError extends Error {
  constructor(message: string, readonly status: number, readonly body: Record<string, unknown>) {
    super(message);
  }
}

async function request<T>(path: string, body?: unknown): Promise<T> {
  const res = await fetch(BASE + path, {
    method: body === undefined ? 'GET' : 'POST',
    headers: body === undefined ? undefined : { 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    throw new ApiError((data as { error?: string }).error ?? `요청이 실패했습니다 (${res.status})`, res.status, data as Record<string, unknown>);
  }
  return data as T;
}

/** ZIP 받기의 진행. 서버는 압축을 다 한 뒤에 보내므로, 응답이 오기 전은 `packing` 이다. */
export type ArchiveProgress = { phase: 'packing' } | { phase: 'receiving'; received: number; total: number | null };

/**
 * 실행의 작업 폴더를 ZIP 으로 받아 브라우저의 다운로드로 넘긴다. 받는 동안 `onProgress` 로 알린다.
 * 받은 파일의 이름과 크기를 돌려준다. `signal` 로 취소하면 저장하지 않는다.
 */
async function downloadArchive(runId: string, onProgress: (p: ArchiveProgress) => void, signal?: AbortSignal): Promise<{ name: string; bytes: number }> {
  onProgress({ phase: 'packing' });
  const res = await fetch(`${BASE}/api/runs/${runId}/archive`, { signal });
  if (!res.ok) {
    const data = await res.json().catch(() => ({}));
    throw new ApiError((data as { error?: string }).error ?? `ZIP 을 받지 못했습니다 (${res.status})`, res.status, data as Record<string, unknown>);
  }
  const length = Number(res.headers.get('content-length'));
  const total = Number.isFinite(length) && length > 0 ? length : null;
  const name = /filename="([^"]+)"/.exec(res.headers.get('content-disposition') ?? '')?.[1] ?? `nexusforge-${runId}.zip`;
  const chunks: Uint8Array[] = [];
  let received = 0;
  onProgress({ phase: 'receiving', received, total });
  const reader = res.body?.getReader();
  if (reader) {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      chunks.push(value);
      received += value.byteLength;
      onProgress({ phase: 'receiving', received, total });
    }
  } else {
    const whole = new Uint8Array(await res.arrayBuffer());
    chunks.push(whole);
    received = whole.byteLength;
  }
  const url = URL.createObjectURL(new Blob(chunks as BlobPart[], { type: 'application/zip' }));
  try {
    const link = document.createElement('a');
    link.href = url;
    link.download = name;
    document.body.appendChild(link);
    link.click();
    link.remove();
  } finally {
    // 브라우저가 저장을 시작할 시간을 두고 놓는다.
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
  }
  return { name, bytes: received };
}

export const api = {
  downloadArchive,
  draftBriefSections: (body: { engine: string; model?: string; summary: string; prd: string; stack: string; architecture: string; convention: string; keep: string[] }) =>
    request<{ sections: { prd: string; stack: string; architecture: string; convention: string }; harness: string | null }>('/api/brief/draft', body),
  bootstrap: () => request<Bootstrap>('/api/bootstrap'),
  startRun: (
    sopId: string,
    goal: string,
    harnessToml?: string,
    engine?: string,
    repoPath?: string,
    referencePath?: string,
    model?: string,
    attachments: { name: string; data: string }[] = [],
    skipSteps?: string[],
  ) => request<{ runId: string }>('/api/runs', { sopId, goal, harnessToml, engine, repoPath, referencePath, model, attachments, skipSteps }),
  /** 작업 폴더를 체크포인트(`checkpoint.saved` 의 번호)로 되돌린다. */
  restore: (runId: string, seq: number) => request<{ ok: boolean }>(`/api/runs/${runId}/restore`, { seq }),
  /** 완료한 SOP 실행을 같은 작업 폴더에서 대화로 이어 간다. */
  continueAsChat: (runId: string, engine: string, model?: string) =>
    request<{ sessionId: string; workspace: string }>(`/api/runs/${runId}/chat`, { engine, model }),
  review: (runId: string) => request<{ review: ApprovalReview | null }>(`/api/runs/${runId}/review`),
  exportTo: (runId: string, path: string) => request<{ path: string }>(`/api/runs/${runId}/export`, { path }),
  openWith: (runId: string, opener: 'folder' | 'editor', confirmRepositories = false) =>
    request<{ ok: boolean }>(`/api/runs/${runId}/open`, { with: opener, confirmRepositories }),
  pin: (runId: string, pinned: boolean) => request<{ pinned: boolean }>(`/api/runs/${runId}/pin`, { pinned }),
  uncommitted: () => request<{ counts: Record<string, number> }>('/api/runs/uncommitted'),
  stats: () => request<Dashboard>('/api/stats'),
  checkEngine: (engine: string, model?: string) => request<EngineCheck>(`/api/engines/${engine}/check`, { model }),
  addModel: (engine: string, model: { id: string; name: string; description?: string }) =>
    request<{ ok: boolean }>(`/api/engines/${engine}/models`, model),
  removeModel: (engine: string, id: string) => request<{ ok: boolean }>(`/api/engines/${engine}/models/delete`, { id }),
  numberRequirements: (prd: string) => request<{ prd: string; added: number; total: number }>('/api/brief/number', { prd }),
  loadBriefFile: (path: string) => request<{ brief: BriefFile | null; file: string }>('/api/brief/load', { path }),
  saveBriefFile: (path: string, brief: BriefFile, overwrite = false) =>
    request<{ path: string }>('/api/brief/save', { path, brief, overwrite }),
  /** 참조 문서 폴더를 시작하기 전에 확인한다. `engine` 을 주면 그 엔진이 PDF·이미지를 받는지까지 따진다. */
  checkReference: (path: string, engine?: string) => request<ReferenceCheck>('/api/reference/check', { path, engine }),
  /** 지난 실행 목록(최근 것부터) */
  runs: () => request<{ runs: RunSummary[] }>('/api/runs'),
  /** 실행을 시작할 때 고정한 설정. 스냅샷을 남기기 전에 만든 실행이면 실패한다(404). */
  runConfig: (runId: string) => request<RunConfig>(`/api/runs/${runId}/config`),
  stopRun: (runId: string) => request<{ ok: boolean }>(`/api/runs/${runId}/stop`, {}),
  resumeRun: (runId: string) => request<{ ok: boolean }>(`/api/runs/${runId}/resume`, {}),
  /** 승인 요청에 답한다. 반려 사유는 재개할 때 다시 할 단계의 에이전트에게 전달된다. */
  approve: (runId: string, stepId: string, approved: boolean, reason?: string) =>
    request<{ ok: boolean }>(`/api/runs/${runId}/approval`, { stepId, approved, reason }),
  startChat: (engine: string, harnessToml?: string, repoPath?: string, brief?: string, referencePath?: string, model?: string) =>
    request<{ sessionId: string; engine: string; harness: string; workspace: string }>('/api/chat', {
      engine,
      harnessToml,
      repoPath,
      brief,
      referencePath,
      model,
    }),
  /** 미리보기 설정과 서버 상태 */
  preview: (runId: string) => request<PreviewInfo>(`/api/runs/${runId}/preview`),
  /** 하네스의 [preview] 명령으로 개발 서버를 띄운다. 이미 돌고 있으면 그대로 둔다. */
  startPreview: (runId: string) => request<PreviewInfo>(`/api/runs/${runId}/preview/start`, {}),
  stopPreview: (runId: string) => request<PreviewInfo>(`/api/runs/${runId}/preview/stop`, {}),
  changes: (runId: string) => request<RepoChanges>(`/api/runs/${runId}/changes`),
  /** `secretsReviewed` 는 변경에 시크릿 경고가 있을 때, 사람이 확인하고 커밋하기로 했다는 표시다. */
  commit: (runId: string, message: string, tree: string, secretsReviewed = false) =>
    request<Committed>(`/api/runs/${runId}/commit`, { message, tree, secretsReviewed }),
  /**
   * 실행의 기록과 작업 폴더를 지운다. 저장소를 연결한 실행에 커밋하지 않은 변경이 있으면 지우지 않고
   * 그 개수(`uncommitted`)를 돌려준다. 확인을 받은 뒤 `discardChanges` 로 다시 부른다.
   */
  deleteRun: async (runId: string, discardChanges = false): Promise<{ ok: true; branch: string | null } | { ok: false; uncommitted: number }> => {
    const res = await fetch(`${BASE}/api/runs/${runId}/delete`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ discardChanges }),
    });
    const data = (await res.json().catch(() => ({}))) as { error?: string; uncommitted?: number; branch?: string | null };
    if (res.ok) return { ok: true, branch: data.branch ?? null };
    if (res.status === 409 && typeof data.uncommitted === 'number') return { ok: false, uncommitted: data.uncommitted };
    throw new Error(data.error ?? `요청이 실패했습니다 (${res.status})`);
  },
  /** 지시를 보낸다. `attachments` 의 `data` 는 base64(또는 data URL)다. */
  sendMessage: (sessionId: string, text: string, attachments: { name: string; data: string }[] = []) =>
    request<{ ok: boolean }>(`/api/chat/${sessionId}/messages`, { text, attachments }),
  /** 대화에 붙인 자료의 내용을 볼 주소 */
  attachmentUrl: (runId: string, name: string) => `${BASE}/api/runs/${runId}/attachment?name=${encodeURIComponent(name)}`,
  stopChat: (sessionId: string) => request<{ ok: boolean }>(`/api/chat/${sessionId}/stop`, {}),
  files: (runId: string) => request<{ workspace: string; files: WorkspaceFile[] }>(`/api/runs/${runId}/files`),
  file: (runId: string, path: string) =>
    request<{ path: string; content: string; truncated: boolean }>(
      `/api/runs/${runId}/file?path=${encodeURIComponent(path)}`,
    ),
  /** 전역 메모와, 실행(또는 저장소 경로)을 주면 그 저장소의 메모 */
  memory: (target: { run?: string | null; repo?: string | null } = {}) => {
    const query = new URLSearchParams();
    if (target.run) query.set('run', target.run);
    else if (target.repo) query.set('repo', target.repo);
    return request<{ entries: MemoryEntry[]; repo: string | null }>(`/api/memory?${query}`);
  },
  forget: (id: string, scope: MemoryEntry['scope'], target: { run?: string | null; repo?: string | null } = {}) =>
    request<{ ok: boolean }>(`/api/memory/${id}/delete`, { scope, ...target }),
  moveMemory: (id: string, scope: MemoryEntry['scope'], target: { run?: string | null; repo?: string | null }) =>
    request<{ scope: MemoryEntry['scope'] }>(`/api/memory/${id}/move`, { scope, ...target }),
  insights: () => request<{ stats: InsightStats; proposals: Proposal[] }>('/api/insights'),
  propose: (engine: string) =>
    request<{ created: number; dropped: string[]; proposals: Proposal[] }>('/api/insights/propose', { engine }),
  resolveProposal: (id: string, approve: boolean) =>
    request<{ proposal: Proposal; proposals: Proposal[] }>(`/api/insights/proposals/${id}`, { approve }),
  sandboxStatus: (harnessToml?: string) => request<SandboxStatus>('/api/sandbox/status', { harnessToml }),
  sandboxPull: (harnessToml?: string) => request<SandboxStatus>('/api/sandbox/pull', { harnessToml }),
  /** 하네스의 이미지를 templates/images 의 정의로 만들기 시작한다. 진행은 sandboxStatus 의 build 로 본다. */
  sandboxBuild: (harnessToml?: string) => request<SandboxStatus>('/api/sandbox/build', { harnessToml }),
  /** 원격 접속 상태, 팀원, 연결, 프로젝트(remote.toml). 꺼져 있으면 켜는 방법의 예시 */
  remote: () => request<RemoteOverview>('/api/remote'),
  /** 팀원을 더한다. 임시 비밀번호는 이 응답에만 한 번 온다. */
  addRemoteAccount: (account: { id: string; name: string; email: string; role: RemoteRole }) =>
    request<{ password: string }>('/api/remote/accounts', account),
  /** 임시 비밀번호로 바꾼다. 그 팀원의 연결은 모두 끊긴다. */
  resetRemotePassword: (id: string) => request<{ password: string }>(`/api/remote/accounts/${encodeURIComponent(id)}/password`, {}),
  resetRemoteTotp: (id: string) => request<{ ok: boolean }>(`/api/remote/accounts/${encodeURIComponent(id)}/totp`, {}),
  setRemoteDisabled: (id: string, disabled: boolean) =>
    request<{ ok: boolean }>(`/api/remote/accounts/${encodeURIComponent(id)}/disabled`, { disabled }),
  setRemoteRole: (id: string, role: RemoteRole) => request<{ ok: boolean }>(`/api/remote/accounts/${encodeURIComponent(id)}/role`, { role }),
  revokeRemoteGrant: (id: string) => request<{ ok: boolean }>(`/api/remote/grants/${encodeURIComponent(id)}/revoke`, {}),
  /** 이 PC 의 폴더를 둘러본다. `path` 가 없으면 홈 폴더에서 시작한다. */
  folders: (path?: string) => request<FolderListing>('/api/folders', { path }),
  /** 연결하려는 저장소를 시작 전에 확인한다. 저장소가 아니면 이유와 함께 실패한다. */
  inspectRepo: (path: string) =>
    request<{ repo: Omit<RepoLink, 'branch'>; stacks: string[]; presets: string[] }>('/api/repo/inspect', { path }),
  detect: (path: string) =>
    request<{ stacks: string[]; presets: string[]; hasHarness: boolean }>('/api/harness/detect', { path }),
  generate: (presets: string[], level: string, minCoverage?: number) =>
    request<Generated>('/api/harness/generate', { presets, level, minCoverage }),
  save: (path: string, toml: string, overwrite: boolean) =>
    request<{ path: string }>('/api/harness/save', { path, toml, overwrite }),
};

/** 연결이 끊긴 뒤 브라우저가 다시 붙기를 기다리는 시간. 넘으면 끊긴 것으로 알린다. */
const RECONNECT_GRACE_MS = 15_000;

/** 서버가 보낸 한 줄을 읽는다. 읽지 못한 줄은 버린다(구독을 끊지 않는다). */
function parseMessage<T>(data: unknown): T | null {
  try {
    return JSON.parse(String(data)) as T;
  } catch {
    return null;
  }
}

/**
 * 실행 이벤트를 구독한다. 실행이 완료되면 스스로 닫는다. 돌려주는 함수로 직접 닫을 수도 있다.
 * `keepOpen` 이면 완료된 뒤에도 열어 둔다(저장소를 연결한 실행은 끝난 뒤에 커밋 이벤트가 온다).
 * 실패하거나 멈춘 실행은 재개할 수 있으므로 닫지 않는다.
 *
 * 연결이 끊기면 브라우저가 알아서 다시 붙고, 서버는 마지막으로 받은 번호 뒤의 이벤트만 다시 보낸다.
 * 그래도 같은 이벤트가 두 번 오면 번호(`seq`)로 걸러 낸다.
 */
export function subscribe(
  runId: string,
  onEvent: (e: RunEvent) => void,
  onError: () => void,
  keepOpen = false,
  onProgress?: (p: CallProgress) => void,
): () => void {
  const source = new EventSource(`${BASE}/api/runs/${runId}/events`);
  if (onProgress) {
    source.addEventListener('progress', (m) => {
      const progress = parseMessage<CallProgress>((m as MessageEvent).data);
      if (progress) onProgress(progress);
    });
  }
  let lastSeq = 0;
  let giveUp: ReturnType<typeof setTimeout> | null = null;
  const settle = () => {
    if (giveUp) clearTimeout(giveUp);
    giveUp = null;
  };
  const close = () => {
    settle();
    source.close();
  };
  source.onopen = settle;
  source.onmessage = (m) => {
    settle();
    const event = parseMessage<RunEvent>(m.data);
    if (!event || event.seq <= lastSeq) return;
    lastSeq = event.seq;
    onEvent(event);
    if (!keepOpen && event.type === 'run.completed') close();
  };
  source.onerror = () => {
    // 서버가 거절했으면(없는 실행 등) 브라우저가 다시 붙지 않는다.
    if (source.readyState === EventSource.CLOSED) {
      settle();
      onError();
      return;
    }
    // 다시 붙는 중이다. 한동안 붙지 못하면 끊긴 것으로 본다.
    if (!giveUp) {
      giveUp = setTimeout(() => {
        close();
        onError();
      }, RECONNECT_GRACE_MS);
    }
  };
  return close;
}
