'use client';

import { useEffect, useState } from 'react';

import { api } from '@/lib/api';
import type { RunSummary, Sop } from '@/lib/types';
import { useDialog } from '@/lib/ui';

const time = new Intl.DateTimeFormat('ko-KR', { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false });

/** 목록에 보여 줄 상태. 끝나지 않은 채 남은 실행(서버가 기억하지 못함)은 진행 중이 아니라 중단된 것이다. */
function statusOf(run: RunSummary): { label: string; tone: string } {
  if (run.kind === 'chat') {
    if (run.status === 'running') return run.live ? { label: '작업 중', tone: 'warn' } : { label: '중단됨', tone: 'bad' };
    return { label: `지시 ${run.turns}건`, tone: '' };
  }
  switch (run.status) {
    case 'completed':
      return { label: '완료', tone: 'ok' };
    case 'failed':
      return { label: '실패', tone: 'bad' };
    case 'stopped':
      return { label: '멈춤', tone: 'warn' };
    default:
      return run.live ? { label: '진행 중', tone: 'warn' } : { label: '중단됨', tone: 'bad' };
  }
}

/**
 * 지난 실행 목록. 실행마다 남는 기록에서 만들므로 서버를 다시 시작해도 보인다.
 * 열면 기록과 파일을 볼 수 있고, 저장소를 연결한 실행은 남은 변경을 커밋할 수 있다.
 */
export function History({
  sops,
  currentId,
  openIds,
  onOpen,
  onClose,
}: {
  sops: Sop[];
  /** 지금 화면에 열려 있는 실행 */
  currentId: string | null;
  /** 화면이 붙들고 있는 실행(보고 있지 않은 모드의 것까지). 이 실행들은 지울 수 없다. */
  openIds: string[];
  onOpen: (run: RunSummary) => void;
  onClose: () => void;
}) {
  const [runs, setRuns] = useState<RunSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState('');
  // 삭제를 확인받는 중인 실행. `uncommitted` 는 함께 사라질 커밋하지 않은 변경 수(서버가 알려 준 뒤에 채운다).
  const [confirming, setConfirming] = useState<{ id: string; uncommitted: number } | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const dialog = useDialog<HTMLDivElement>(onClose);

  const remove = async (run: RunSummary, discardChanges: boolean) => {
    setDeleting(true);
    setError(null);
    setNotice(null);
    try {
      const result = await api.deleteRun(run.id, discardChanges);
      if (!result.ok) {
        // 커밋하지 않은 변경이 있다. 한 번 더 확인받는다.
        setConfirming({ id: run.id, uncommitted: result.uncommitted });
        return;
      }
      setConfirming(null);
      setRuns((list) => (list ?? []).filter((r) => r.id !== run.id));
      setNotice(
        result.branch && run.commits > 0
          ? `지웠습니다. 결과 브랜치 ${result.branch} 와 그 커밋은 원본 저장소에 남아 있습니다.`
          : '지웠습니다.',
      );
    } catch (e) {
      setConfirming(null);
      setError((e as Error).message);
    } finally {
      setDeleting(false);
    }
  };

  useEffect(() => {
    api
      .runs()
      .then((r) => setRuns(r.runs))
      .catch((e: Error) => setError(e.message));
  }, []);

  const sopName = (id?: string | null) => sops.find((s) => s.id === id)?.name ?? id ?? 'SOP';
  const needle = query.trim().toLowerCase();
  const shown = (runs ?? []).filter(
    (r) => !needle || r.title.toLowerCase().includes(needle) || (r.repo?.source ?? '').toLowerCase().includes(needle) || r.id.includes(needle),
  );

  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div ref={dialog} className="modal" role="dialog" aria-modal="true" aria-label="지난 실행">
        <header className="modal-head">
          <div>
            <h2>지난 실행</h2>
            <p>
              열면 기록과 파일을 다시 볼 수 있고, 저장소를 연결한 실행은 남은 변경을 커밋할 수 있습니다. 이어서 쓸 수 없는 실행은 읽기 전용으로 열립니다. 필요 없는 실행은 지울 수 있습니다.
            </p>
          </div>
          <button className="btn btn-ghost" onClick={onClose} aria-label="닫기">
            닫기
          </button>
        </header>

        <div className="history">
          {error && <p className="msg-bad">{error}</p>}
          {notice && <p className="panel-note" role="status">{notice}</p>}
          {runs === null && !error && <p className="panel-note">기록을 읽는 중…</p>}
          {runs !== null && runs.length === 0 && <p className="panel-note">아직 실행한 기록이 없습니다.</p>}
          {runs !== null && runs.length > 6 && (
            <input
              className="goal history-filter"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="제목이나 저장소 경로로 찾기"
              aria-label="지난 실행 찾기"
              spellCheck={false}
            />
          )}
          {runs !== null && runs.length > 0 && shown.length === 0 && <p className="panel-note">찾는 실행이 없습니다.</p>}
          <ul className="history-list">
            {shown.map((r) => {
              const status = statusOf(r);
              const current = r.id === currentId;
              const held = openIds.includes(r.id);
              const asking = confirming?.id === r.id ? confirming : null;
              return (
                <li key={r.id} className={current ? 'is-current' : ''}>
                  <div className="history-main">
                    <b title={r.title}>{r.title || '(제목 없음)'}</b>
                    <small>
                      {time.format(new Date(r.startedTs))} · {r.kind === 'chat' ? '대화형 개발' : sopName(r.sopId)}
                      {r.kind === 'sop' && ` · ${r.provider === 'simulated' ? '시뮬레이션' : (r.provider ?? '')}`}
                    </small>
                    {r.repo && (
                      <small className="history-repo" title={r.repo.source}>
                        {r.repo.source} → {r.repo.branch}
                        {r.commits > 0 ? ` · 커밋 ${r.commits}개` : ' · 커밋 없음'}
                      </small>
                    )}
                  </div>
                  <span className={`chip${status.tone ? ` chip-${status.tone}` : ''}`}>{status.label}</span>
                  <span className={`chip${r.live ? ' chip-ok' : ''}`} title={r.live ? '이어서 쓸 수 있습니다. 서버를 다시 시작했어도 시작할 때 고정한 설정으로 이어 갑니다.' : '기록으로만 남은 실행입니다(실행 설정이 남아 있지 않거나 그 엔진을 쓸 수 없습니다). 보고 커밋할 수는 있지만 이어서 실행할 수는 없습니다.'}>
                    {r.live ? '이어서 가능' : '읽기 전용'}
                  </span>
                  <button className="btn" onClick={() => onOpen(r)} disabled={current} aria-label={`${r.title} 열기`}>
                    {current ? '열려 있음' : '열기'}
                  </button>
                  <button
                    className="btn btn-ghost"
                    onClick={() => setConfirming({ id: r.id, uncommitted: 0 })}
                    disabled={held || deleting || asking !== null}
                    aria-label={`${r.title} 삭제`}
                    title={held ? '화면에 열려 있는 실행은 지울 수 없습니다. 새 대화나 새 실행을 시작한 뒤에 지우세요.' : '이 실행의 기록과 작업 폴더를 지웁니다.'}
                  >
                    삭제
                  </button>
                  {asking && (
                    <div className="history-confirm" role="alertdialog" aria-label="실행 삭제">
                      <span>
                        {asking.uncommitted > 0
                          ? `커밋하지 않은 변경이 ${asking.uncommitted}개 있습니다. 지우면 함께 사라집니다.`
                          : '기록, 작업 폴더, 붙인 자료를 지웁니다. 되돌릴 수 없습니다.'}
                        {r.repo && ` 결과 브랜치 ${r.repo.branch} 는 지우지 않습니다.`}
                      </span>
                      <button className="btn btn-danger" onClick={() => void remove(r, asking.uncommitted > 0)} disabled={deleting}>
                        {deleting ? '지우는 중…' : asking.uncommitted > 0 ? '변경까지 지우기' : '지우기'}
                      </button>
                      <button className="btn" onClick={() => setConfirming(null)} disabled={deleting}>
                        취소
                      </button>
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        </div>
      </div>
    </div>
  );
}
