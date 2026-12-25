'use client';

import { useEffect, useRef, useState } from 'react';

import { type ArchiveProgress, api, ApiError } from '@/lib/api';
import type { WorkspaceFile } from '@/lib/types';

/** 한 번에 그리는 파일 수. 큰 저장소에서 목록이 화면을 멈추게 하지 않는다. */
const SHOWN = 300;
/** 파일이 이보다 많으면 찾기 칸을 보여 준다. */
const FILTER_FROM = 12;
/** 다 받았다는 알림을 보여 두는 시간 */
const DONE_TOAST_MS = 6000;

const sizeLabel = (n: number) => (n >= 1_048_576 ? `${(n / 1_048_576).toFixed(1)}MB` : n >= 1024 ? `${(n / 1024).toFixed(1)}KB` : `${n}B`);

/** ZIP 받기 버튼에 적는 진행 */
function archiveLabel(p: ArchiveProgress): string {
  if (p.phase === 'packing') return '압축 중…';
  if (p.total) return `받는 중 ${Math.min(100, Math.floor((p.received / p.total) * 100))}%`;
  return `받는 중 ${sizeLabel(p.received)}`;
}

/** 격리 작업 폴더의 파일 목록과 내용 보기. `version` 이 바뀌면 목록을 다시 읽는다. */
export function Files({
  runId,
  version,
  request,
  onExport,
}: {
  runId: string | null;
  version: number;
  /** 다른 곳(승인 카드)에서 열어 달라고 한 파일. `n` 이 바뀔 때마다 연다. */
  request?: { path: string; n: number } | null;
  /** 폴더로 내보내기: 폴더를 고르는 창을 연다 */
  onExport?: () => void;
}) {
  const [files, setFiles] = useState<WorkspaceFile[]>([]);
  const [workspace, setWorkspace] = useState('');
  const [open, setOpen] = useState<{ path: string; content: string; truncated: boolean } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState('');
  const [notice, setNotice] = useState<string | null>(null);
  /** ZIP 받기 진행. 받는 중이 아니면 null */
  const [archive, setArchive] = useState<ArchiveProgress | null>(null);
  /** 다 받은 ZIP(알림) */
  const [archived, setArchived] = useState<{ name: string; bytes: number } | null>(null);
  const archiveAbort = useRef<AbortController | null>(null);

  // 화면을 떠나면 받던 ZIP 은 그만 받는다.
  useEffect(() => () => archiveAbort.current?.abort(), []);
  // 다 받았다는 알림은 잠시 뒤 스스로 닫힌다.
  useEffect(() => {
    if (!archived) return;
    const timer = setTimeout(() => setArchived(null), DONE_TOAST_MS);
    return () => clearTimeout(timer);
  }, [archived]);
  /** VS Code 로 열기 전에 서버가 찾은, 에이전트가 만들었을 수 있는 git 저장소. 사람이 확인해야 연다.
   *  경고를 받은 실행(`runId`)에만 보이고, 확인 버튼도 그 실행에만 적용된다. */
  const [repoWarning, setRepoWarning] = useState<{ runId: string; message: string; places: string[]; total: number } | null>(null);
  /** 경고는 지금 보는 실행의 것일 때만 보인다(다른 실행으로 옮긴 뒤 도착한 응답이 그 실행에 적용되지 않게). */
  const shownWarning = repoWarning && repoWarning.runId === runId ? repoWarning : null;

  // 다른 실행으로 옮기면 앞 실행의 저장소 경고는 지운다.
  // biome-ignore lint/correctness/useExhaustiveDependencies: 실행이 바뀔 때 앞 실행의 경고를 지우려고 runId 를 넣었다
  useEffect(() => setRepoWarning(null), [runId]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: version 은 파일 목록을 다시 읽을 때를 알리는 값이다
  useEffect(() => {
    if (!runId) {
      setFiles([]);
      setOpen(null);
      return;
    }
    let stale = false;
    api
      .files(runId)
      .then((r) => {
        if (stale) return;
        setFiles(r.files);
        setWorkspace(r.workspace);
        setError(null);
      })
      .catch((e: Error) => !stale && setError(e.message));
    return () => {
      stale = true;
    };
  }, [runId, version]);

  // 열어 둔 파일은 내용이 바뀌었을 수 있으니 함께 다시 읽는다.
  // biome-ignore lint/correctness/useExhaustiveDependencies: 열어 둔 파일은 version 이 바뀔 때만 다시 읽는다. open 을 넣으면 읽을 때마다 다시 읽는다. runId 는 이 화면이 실행마다 새로 만들어져(key) 바뀌지 않는다
  useEffect(() => {
    if (!runId || !open) return;
    let stale = false;
    api
      .file(runId, open.path)
      .then((f) => !stale && setOpen(f))
      .catch(() => !stale && setOpen(null));
    return () => {
      stale = true;
    };
  }, [version]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: 열어 달라는 요청(n)이 새로 올 때만 연다. runId 는 이 화면이 실행마다 새로 만들어져(key) 바뀌지 않는다
  useEffect(() => {
    if (request && runId) show(request.path);
  }, [request?.n]);

  /** `confirmRepositories` 는 저장소 경고를 본 사람이 "그래도 열기"를 눌렀을 때만 참이고, 그때 `target` 은 경고를 받은 실행이다. */
  const openWith = (opener: 'folder' | 'editor', target: string | null = runId, confirmRepositories = false) => {
    if (!target) return;
    setNotice(null);
    setError(null);
    setRepoWarning(null);
    api
      .openWith(target, opener, confirmRepositories)
      .then(() => setNotice(opener === 'folder' ? '탐색기에서 열었습니다.' : 'VS Code 로 열었습니다.'))
      .catch((e: Error) => {
        if (e instanceof ApiError && e.status === 409 && Array.isArray(e.body.repositories)) {
          const places = e.body.repositories.map(String);
          const total = typeof e.body.total === 'number' ? e.body.total : places.length;
          setRepoWarning({ runId: target, message: e.message, places, total });
        } else {
          setError(e.message);
        }
      });
  };

  const downloadZip = () => {
    if (!runId || archive) return;
    const abort = new AbortController();
    archiveAbort.current = abort;
    setError(null);
    setArchived(null);
    api
      .downloadArchive(runId, setArchive, abort.signal)
      .then(setArchived)
      .catch((e: Error) => !abort.signal.aborted && setError(e.message))
      .finally(() => {
        if (archiveAbort.current === abort) archiveAbort.current = null;
        setArchive(null);
      });
  };

  const show = (path: string) => {
    if (!runId) return;
    api
      .file(runId, path)
      .then(setOpen)
      .catch((e: Error) => setError(e.message));
  };

  if (!runId) {
    return (
      <div className="empty">
        <b>아직 작업 폴더가 없습니다</b>
        <span>SOP 또는 대화를 시작하면 전용 작업 폴더가 만들어지고, 역할자가 작성한 산출물이 여기에 나타납니다.</span>
      </div>
    );
  }

  if (open) {
    return (
      <div className="files">
        <div className="file-head">
          <button type="button" className="btn btn-ghost" onClick={() => setOpen(null)}>
            ← 목록
          </button>
          <code>{open.path}</code>
        </div>
        <pre className="file-content">{open.content}</pre>
        {open.truncated && <p className="panel-note">파일이 커서 앞부분만 표시했습니다.</p>}
      </div>
    );
  }

  const needle = query.trim().toLowerCase();
  const matched = needle ? files.filter((f) => f.path.toLowerCase().includes(needle)) : files;
  const shown = matched.slice(0, SHOWN);

  return (
    <div className="files">
      <p className="panel-note">
        격리 작업 폴더: <code>{workspace}</code>
      </p>
      <div className="file-tools" role="toolbar" aria-label="작업 결과 꺼내기">
        <button
          type="button"
          className={`btn${archive ? ' is-busy' : ''}`}
          onClick={downloadZip}
          disabled={files.length === 0 || archive !== null}
          aria-busy={archive !== null}
          title="작업 폴더의 파일을 ZIP 하나로 받습니다(빌드 캐시 제외)."
        >
          {archive ? archiveLabel(archive) : 'ZIP 받기'}
        </button>
        {onExport && (
          <button type="button" className="btn" onClick={onExport} disabled={files.length === 0} title="고른 폴더 아래에 새 폴더를 만들어 복사합니다. 있던 파일은 덮어쓰지 않습니다.">
            폴더로 내보내기
          </button>
        )}
        <button type="button" className="btn" onClick={() => openWith('folder')} title="이 PC 의 파일 탐색기로 작업 폴더를 엽니다.">
          탐색기에서 열기
        </button>
        <button type="button" className="btn" onClick={() => openWith('editor')} title="VS Code(code 명령)로 작업 폴더를 엽니다.">
          VS Code 로 열기
        </button>
      </div>
      <p className="panel-note">
        VS Code 가 이 폴더를 신뢰할지 물으면 &lsquo;신뢰하지 않음&rsquo;(제한 모드)을 고르세요. 에이전트는 작업 폴더의 <code>.git</code> 을 바꿀 수 있고,
        신뢰한 폴더에서는 VS Code 의 git 기능이 그 설정대로 이 PC 에서 git 을 실행합니다.
      </p>
      {shownWarning && (
        <div className="msg-bad" role="alert">
          <p>{shownWarning.message}</p>
          <ul>
            {shownWarning.places.map((place) => (
              <li key={place}>
                <code>{place}</code>
              </li>
            ))}
          </ul>
          {shownWarning.total > shownWarning.places.length && <p>외 {shownWarning.total - shownWarning.places.length}곳</p>}
          <p>그 폴더를 지우거나 옮긴 뒤 다시 여는 것이 안전합니다. 그래도 열려면 VS Code 에서 이 폴더를 신뢰하지 마세요.</p>
          <button type="button" className="btn" onClick={() => openWith('editor', shownWarning.runId, true)}>
            확인했습니다. 그래도 VS Code 로 열기
          </button>{' '}
          <button type="button" className="btn btn-ghost" onClick={() => setRepoWarning(null)}>
            취소
          </button>
        </div>
      )}
      {notice && <p className="msg-ok" role="status">{notice}</p>}
      {archived && (
        <div className="toast" role="status">
          <span>
            ZIP 을 받았습니다: <code>{archived.name}</code> · {sizeLabel(archived.bytes)}. 다운로드 폴더를 확인하세요.
          </span>
          <button type="button" className="banner-close" onClick={() => setArchived(null)} aria-label="알림 닫기">
            ×
          </button>
        </div>
      )}
      {error && <p className="msg-bad">{error}</p>}
      {files.length > FILTER_FROM && (
        <div className="file-filter">
          <input
            className="goal"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="경로에서 찾기"
            aria-label="파일 찾기"
            spellCheck={false}
          />
          <small>
            {needle ? `${matched.length} / ` : ''}
            {files.length}개
          </small>
        </div>
      )}
      {files.length === 0 ? (
        <p className="panel-note">아직 파일이 없습니다.</p>
      ) : matched.length === 0 ? (
        <p className="panel-note">찾는 경로가 없습니다.</p>
      ) : (
        <>
          <ul className="file-list">
            {shown.map((f) => (
              <li key={f.path}>
                <button type="button" onClick={() => show(f.path)}>
                  <code>{f.path}</code>
                  <small>{f.bytes} B</small>
                </button>
              </li>
            ))}
          </ul>
          {matched.length > shown.length && (
            <p className="panel-note">
              {matched.length}개 중 앞의 {shown.length}개만 표시했습니다. 찾기로 좁혀 보세요.
            </p>
          )}
        </>
      )}
    </div>
  );
}
