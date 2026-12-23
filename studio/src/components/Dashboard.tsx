'use client';

import { useEffect, useState } from 'react';

import { api } from '@/lib/api';
import type { Dashboard as Data, StatGroup } from '@/lib/types';
import { useDialog } from '@/lib/ui';

import { ERROR_LABEL } from './EngineManager';

/** 비율. 분모가 0 이면 셀 것이 없다는 뜻이라 "—" 로 보여 준다. */
const rate = (part: number, whole: number) => (whole === 0 ? '—' : `${Math.round((part / whole) * 100)}%`);
const seconds = (ms: number) => (ms >= 60_000 ? `${(ms / 60_000).toFixed(1)}분` : `${(ms / 1000).toFixed(1)}초`);

/** 하나의 숫자를 크게 보여 주는 타일 */
function Tile({ label, value, detail }: { label: string; value: string; detail: string }) {
  return (
    <div className="stat-tile">
      <small>{label}</small>
      <b>{value}</b>
      <span>{detail}</span>
    </div>
  );
}

function Tiles({ g }: { g: StatGroup }) {
  return (
    <div className="stat-tiles">
      <Tile label="첫 검증 통과율" value={rate(g.firstPassed, g.firstChecks)} detail={`파일을 바꾼 뒤 처음 돌린 검증 ${g.firstChecks}번 중 ${g.firstPassed}번`} />
      <Tile label="자가 수정 성공률" value={rate(g.healed, g.healNeeded)} detail={`처음 검증에 실패한 ${g.healNeeded}번 중 고쳐서 통과 ${g.healed}번`} />
      <Tile label="SOP 완료율" value={rate(g.completed, g.sopRuns)} detail={`SOP 실행 ${g.sopRuns}번 · 완료 ${g.completed} · 실패 ${g.failed}`} />
      <Tile label="실행당 차단" value={g.runs === 0 ? '—' : (g.blocked / g.runs).toFixed(1)} detail={`실행·대화 ${g.runs}개 · 차단 ${g.blocked} · 서킷 ${g.circuitOpens}`} />
    </div>
  );
}

/** 제안 전후 비교의 한 줄 */
function Compare({ label, before, after }: { label: string; before: string; after: string }) {
  return (
    <tr>
      <th scope="row">{label}</th>
      <td>{before}</td>
      <td>{after}</td>
    </tr>
  );
}

/**
 * 실행 통계. 하네스가 실제로 한 판정과 엔진 호출을 모은 것이다. 실제 AI 실행만 보여 주고,
 * 시뮬레이션 에이전트의 실행은 섞지 않고 개수만 따로 알린다.
 */
export function Dashboard({ onClose }: { onClose: () => void }) {
  const dialog = useDialog<HTMLDivElement>(onClose);
  const [data, setData] = useState<Data | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    api
      .stats()
      .then(setData)
      .catch((e: Error) => setError(e.message));
  }, []);

  const longest = data ? Math.max(1, ...data.steps.map((s) => s.avgMs)) : 1;

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: 대화 상자 바깥을 누르면 닫는 배경이다. 키보드로는 Esc 와 닫기 버튼으로 닫는다
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div ref={dialog} className="modal modal-wide" role="dialog" aria-modal="true" aria-label="실행 통계">
        <header className="modal-head">
          <div>
            <h2>실행 통계</h2>
            <p>감사 로그에서 하네스의 판정과 엔진 호출을 모았습니다. 하네스를 고칠 근거로 쓰세요.</p>
          </div>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            닫기
          </button>
        </header>
        <div className="history dashboard">
          {error && <p className="msg-bad">{error}</p>}
          {!data && !error && <p className="panel-note">집계하는 중…</p>}
          {data && (
            <>
              <h4>실제 AI 실행</h4>
              <Tiles g={data.real} />
              {data.simulated.runs > 0 && (
                <p className="panel-note">시뮬레이션 에이전트의 실행 {data.simulated.runs}개는 위 숫자에 넣지 않았습니다.</p>
              )}

              <h4>단계별 평균 소요 (사람 승인 제외)</h4>
              {data.steps.length === 0 ? (
                <p className="panel-note">실제 AI 로 끝낸 SOP 단계가 아직 없습니다.</p>
              ) : (
                <table className="stat-table">
                  <thead>
                    <tr>
                      <th scope="col">단계</th>
                      <th scope="col" className="bar-col">평균 소요</th>
                      <th scope="col">횟수</th>
                      <th scope="col">엔진 왕복(평균 · 최대)</th>
                    </tr>
                  </thead>
                  <tbody>
                    {data.steps.map((s) => (
                      <tr key={s.sopId + s.stepId}>
                        <th scope="row">
                          {s.title} <small>{s.sopId}</small>
                        </th>
                        <td className="bar-col" title={`${s.title}: 평균 ${seconds(s.avgMs)}`}>
                          <span className="bar" style={{ width: `${(s.avgMs / longest) * 100}%` }} />
                          <span className="bar-value">{seconds(s.avgMs)}</span>
                        </td>
                        <td>{s.count}</td>
                        <td>
                          {s.avgCalls.toFixed(1)} · {s.maxCalls}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}

              <h4>엔진 호출</h4>
              {data.engines.length === 0 ? (
                <p className="panel-note">아직 엔진을 부른 기록이 없습니다.</p>
              ) : (
                <table className="stat-table">
                  <thead>
                    <tr>
                      <th scope="col">엔진</th>
                      <th scope="col">호출</th>
                      <th scope="col">평균 응답</th>
                      <th scope="col">평균 프롬프트</th>
                      <th scope="col">실패</th>
                    </tr>
                  </thead>
                  <tbody>
                    {data.engines.map((e) => (
                      <tr key={e.engine}>
                        <th scope="row">{e.engine}</th>
                        <td>{e.calls}</td>
                        <td>{seconds(e.avgMs)}</td>
                        <td>{e.avgPromptChars > 0 ? `${e.avgPromptChars.toLocaleString()}자` : '—'}</td>
                        <td>
                          {e.failures === 0
                            ? '0'
                            : `${e.failures} (${Object.entries(e.errors)
                                .map(([kind, n]) => `${ERROR_LABEL[kind as keyof typeof ERROR_LABEL] ?? kind} ${n}`)
                                .join(', ')})`}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}

              <h4>승인한 개선 제안의 전후</h4>
              {data.proposals.length === 0 ? (
                <p className="panel-note">승인한 개선 제안이 아직 없습니다.</p>
              ) : (
                data.proposals.map((p) => (
                  <table key={p.id} className="stat-table compare">
                    <caption>
                      {p.title} <small>{new Date(p.resolvedTs).toLocaleString('ko-KR')} 승인</small>
                    </caption>
                    <thead>
                      <tr>
                        <th scope="col" />
                        <th scope="col">승인 전</th>
                        <th scope="col">승인 후</th>
                      </tr>
                    </thead>
                    <tbody>
                      <Compare label="실행·대화" before={String(p.before.runs)} after={String(p.after.runs)} />
                      <Compare label="첫 검증 통과율" before={rate(p.before.firstPassed, p.before.firstChecks)} after={rate(p.after.firstPassed, p.after.firstChecks)} />
                      <Compare label="자가 수정 성공률" before={rate(p.before.healed, p.before.healNeeded)} after={rate(p.after.healed, p.after.healNeeded)} />
                      <Compare
                        label="실행당 차단"
                        before={p.before.runs ? (p.before.blocked / p.before.runs).toFixed(1) : '—'}
                        after={p.after.runs ? (p.after.blocked / p.after.runs).toFixed(1) : '—'}
                      />
                    </tbody>
                  </table>
                ))
              )}
            </>
          )}
        </div>
      </div>
    </div>
  );
}
