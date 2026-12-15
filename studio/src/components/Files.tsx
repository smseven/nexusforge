'use client';

import { useEffect, useState } from 'react';

import { api } from '@/lib/api';
import type { WorkspaceFile } from '@/lib/types';

/** 한 번에 그리는 파일 수. 큰 저장소에서 목록이 화면을 멈추게 하지 않는다. */
const SHOWN = 300;
/** 파일이 이보다 많으면 찾기 칸을 보여 준다. */
const FILTER_FROM = 12;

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
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [version]);

  useEffect(() => {
    if (request && runId) show(request.path);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [request?.n]);

  const openWith = (opener: 'folder' | 'editor') => {
    if (!runId) return;
    setNotice(null);
    api
      .openWith(runId, opener)
      .then(() => setNotice(opener === 'folder' ? '탐색기에서 열었습니다.' : 'VS Code 로 열었습니다.'))
      .catch((e: Error) => setError(e.message));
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
          <button className="btn btn-ghost" onClick={() => setOpen(null)}>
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
        <a className={`btn${files.length === 0 ? ' is-disabled' : ''}`} href={files.length > 0 ? api.archiveUrl(runId) : undefined} download title="작업 폴더의 파일을 ZIP 하나로 받습니다(빌드 캐시 제외).">
          ZIP 받기
        </a>
        {onExport && (
          <button className="btn" onClick={onExport} disabled={files.length === 0} title="고른 폴더 아래에 새 폴더를 만들어 복사합니다. 있던 파일은 덮어쓰지 않습니다.">
            폴더로 내보내기
          </button>
        )}
        <button className="btn" onClick={() => openWith('folder')} title="이 PC 의 파일 탐색기로 작업 폴더를 엽니다.">
          탐색기에서 열기
        </button>
        <button className="btn" onClick={() => openWith('editor')} title="VS Code(code 명령)로 작업 폴더를 엽니다.">
          VS Code 로 열기
        </button>
      </div>
      {notice && <p className="msg-ok" role="status">{notice}</p>}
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
                <button onClick={() => show(f.path)}>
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
