'use client';

import { useEffect, useRef, useState } from 'react';

import { api } from '@/lib/api';
import type { FolderListing } from '@/lib/types';
import { useDialog } from '@/lib/ui';

/**
 * 이 PC 의 폴더를 따라 들어가며 고르는 창. 브라우저의 폴더 선택 창은 실제 경로를 알려 주지 않으므로,
 * 서버가 알려 주는 폴더 목록으로 직접 만든다. `wantRepo` 이면 git 저장소를 고르는 용도다.
 */
export function FolderPicker({
  title,
  initial,
  wantRepo,
  onPick,
  onClose,
}: {
  title: string;
  /** 처음 열 폴더. 비어 있거나 없는 폴더면 홈 폴더에서 시작한다. */
  initial?: string;
  /** git 저장소를 고르는 용도인지. 저장소가 아닌 폴더를 고르려 하면 알려 준다(막지는 않는다). */
  wantRepo: boolean;
  onPick: (path: string) => void;
  onClose: () => void;
}) {
  const [listing, setListing] = useState<FolderListing | null>(null);
  const [typed, setTyped] = useState('');
  const [query, setQuery] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const dialog = useDialog<HTMLDivElement>(onClose);
  // 마지막으로 보낸 요청의 번호. 늦게 도착한 앞선 요청의 답이 나중에 고른 폴더의 목록을 덮어쓰지 않게 한다.
  const latest = useRef(0);
  // 사람이 경로 칸을 고친 횟수. 목록을 읽는 사이에 사람이 경로를 적었으면, 늦게 온 답이 그 글을 덮어쓰지 않게 한다
  const edits = useRef(0);

  const go = (path?: string) => {
    const ticket = ++latest.current;
    const editsBefore = edits.current;
    setLoading(true);
    return api
      .folders(path)
      .then((r) => {
        if (ticket !== latest.current) return;
        setListing(r);
        if (editsBefore === edits.current) setTyped(r.path);
        setQuery('');
        setError(null);
      })
      .catch((e: Error) => ticket === latest.current && setError(e.message))
      .finally(() => ticket === latest.current && setLoading(false));
  };

  // 적어 둔 경로에서 시작하고, 그 폴더를 열 수 없으면 홈 폴더에서 시작한다.
  // biome-ignore lint/correctness/useExhaustiveDependencies: 처음 열 때 한 번만 읽는다. 그 뒤로는 사람이 고른 폴더를 따라간다
  useEffect(() => {
    const start = initial?.trim();
    const ticket = ++latest.current;
    const editsBefore = edits.current;
    setLoading(true);
    api
      .folders(start || undefined)
      .catch(() => api.folders())
      .then((r) => {
        if (ticket !== latest.current) return;
        setListing(r);
        if (editsBefore === edits.current) setTyped(r.path);
      })
      .catch((e: Error) => ticket === latest.current && setError(e.message))
      .finally(() => ticket === latest.current && setLoading(false));
    // 처음 열 때 한 번만 읽는다.
  }, []);

  const needle = query.trim().toLowerCase();
  const dirs = (listing?.dirs ?? []).filter((d) => !needle || d.name.toLowerCase().includes(needle));

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: 대화 상자 바깥을 누르면 닫는 배경이다. 키보드로는 Esc 와 닫기 버튼으로 닫는다
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div ref={dialog} className="modal modal-narrow" role="dialog" aria-modal="true" aria-label={title}>
        <header className="modal-head">
          <div>
            <h2>{title}</h2>
            <p>
              폴더를 눌러 들어가고, 원하는 폴더에서 &quot;이 폴더 선택&quot;을 누릅니다.
              {wantRepo && ' git 저장소인 폴더에는 표시가 붙고, 바로 선택할 수 있습니다.'}
            </p>
          </div>
          <button type="button" className="btn btn-ghost" onClick={onClose} aria-label="닫기">
            닫기
          </button>
        </header>

        <div className="folders">
          <form
            className="field-row"
            onSubmit={(e) => {
              e.preventDefault();
              void go(typed.trim() || undefined);
            }}
          >
            <input
              className="goal"
              value={typed}
              onChange={(e) => {
                edits.current += 1;
                setTyped(e.target.value);
              }}
              placeholder="전체 경로를 적고 Enter"
              aria-label="폴더 경로"
              spellCheck={false}
            />
            <button type="submit" className="btn">
              이동
            </button>
          </form>

          <div className="folder-jump">
            <button type="button" className="btn" onClick={() => listing?.parent && void go(listing.parent)} disabled={!listing?.parent} title="한 단계 위 폴더로 갑니다.">
              ↑ 상위 폴더
            </button>
            {listing?.home && (
              <button type="button" className="btn" onClick={() => void go(listing.home ?? undefined)}>
                홈
              </button>
            )}
            {listing?.roots.map((root) => (
              <button type="button" key={root.path} className="btn" onClick={() => void go(root.path)}>
                {root.name}
              </button>
            ))}
            {(listing?.dirs.length ?? 0) > 12 && (
              <input
                className="goal folder-filter"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="이 폴더에서 찾기"
                aria-label="하위 폴더 찾기"
                spellCheck={false}
              />
            )}
          </div>

          {error && <p className="msg-bad">{error}</p>}
          <ul className="folder-list" aria-label="하위 폴더" aria-busy={loading}>
            {listing && dirs.length === 0 && <li className="folder-empty">{needle ? '찾는 폴더가 없습니다.' : '하위 폴더가 없습니다.'}</li>}
            {dirs.map((d) => (
              <li key={d.path}>
                <button type="button" className="folder-enter" onClick={() => void go(d.path)} title={`${d.path} 로 들어갑니다.`}>
                  <span aria-hidden>📁</span>
                  <code>{d.name}</code>
                  {d.repo && <span className="chip chip-ok">git 저장소</span>}
                </button>
                {d.repo && wantRepo && (
                  <button type="button" className="btn" onClick={() => onPick(d.path)} aria-label={`${d.name} 선택`}>
                    선택
                  </button>
                )}
              </li>
            ))}
          </ul>
          {listing?.truncated && <p className="panel-note">하위 폴더가 많아 앞의 500개만 표시했습니다. 경로를 직접 적어 이동하세요.</p>}
        </div>

        <footer className="modal-foot">
          <div className="foot-msg">
            {listing &&
              (wantRepo ? (
                listing.repo ? (
                  <span className="msg-ok">이 폴더는 git 저장소입니다.</span>
                ) : (
                  <span className="msg-warn">이 폴더는 git 저장소의 최상위가 아닙니다. 저장소로는 쓸 수 없습니다.</span>
                )
              ) : (
                <code>{listing.path}</code>
              ))}
          </div>
          <button type="button" className="btn btn-primary" disabled={!listing} onClick={() => listing && onPick(listing.path)}>
            이 폴더 선택
          </button>
        </footer>
      </div>
    </div>
  );
}
