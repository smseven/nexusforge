'use client';

import { useEffect, useState } from 'react';

import { api } from '@/lib/api';
import type { WorkspaceFile } from '@/lib/types';

/** 한 번에 그리는 파일 수. 큰 저장소에서 목록이 화면을 멈추게 하지 않는다. */
const SHOWN = 300;
/** 파일이 이보다 많으면 찾기 칸을 보여 준다. */
const FILTER_FROM = 12;

/** 격리 작업 폴더의 파일 목록과 내용 보기. `version` 이 바뀌면 목록을 다시 읽는다. */
export function Files({ runId, version }: { runId: string | null; version: number }) {
  const [files, setFiles] = useState<WorkspaceFile[]>([]);
  const [workspace, setWorkspace] = useState('');
  const [open, setOpen] = useState<{ path: string; content: string; truncated: boolean } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState('');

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
