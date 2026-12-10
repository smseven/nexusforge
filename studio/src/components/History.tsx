'use client';

import { useEffect, useState } from 'react';

import { api } from '@/lib/api';
import type { RunSummary, Sop } from '@/lib/types';
import { useEscape } from '@/lib/ui';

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
  onOpen,
  onClose,
}: {
  sops: Sop[];
  /** 지금 화면에 열려 있는 실행 */
  currentId: string | null;
  onOpen: (run: RunSummary) => void;
  onClose: () => void;
}) {
  const [runs, setRuns] = useState<RunSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState('');
  useEscape(onClose);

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
      <div className="modal" role="dialog" aria-modal="true" aria-label="지난 실행">
        <header className="modal-head">
          <div>
            <h2>지난 실행</h2>
            <p>
              열면 기록과 파일을 다시 볼 수 있고, 저장소를 연결한 실행은 남은 변경을 커밋할 수 있습니다. 서버가 아직 기억하는 실행은 이어서 쓸 수 있고, 그 밖의 실행은 읽기 전용으로 열립니다.
            </p>
          </div>
          <button className="btn btn-ghost" onClick={onClose} aria-label="닫기">
            닫기
          </button>
        </header>

        <div className="history">
          {error && <p className="msg-bad">{error}</p>}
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
                </li>
              );
            })}
          </ul>
        </div>
      </div>
    </div>
  );
}
