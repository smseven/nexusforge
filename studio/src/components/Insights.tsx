'use client';

import { useEffect, useState } from 'react';

import { api } from '@/lib/api';
import type { EngineInfo, InsightStats, Proposal } from '@/lib/types';
import { useDialog } from '@/lib/ui';

const EFFECT: Record<Proposal['effect'], { label: string; tone: string; hint: string }> = {
  knowledge: { label: '스킬 추가', tone: 'skill', hint: '통제 수준은 그대로 두고 에이전트에게 방법을 가르칩니다.' },
  tighten: { label: '통제 강화', tone: 'ok', hint: '하네스 규칙이 더 엄격해집니다.' },
  loosen: { label: '통제 완화 · 주의', tone: 'bad', hint: '에이전트가 할 수 있는 일이 늘어납니다. 꼭 필요한지 확인하세요.' },
};

const LIST_LABEL: Record<string, string> = {
  allowed_commands: '허용 명령 (sandbox.allowed_commands)',
  blocked_commands: '차단 명령 (guardrails.blocked_commands)',
  blocked_paths: '보호 경로 (guardrails.blocked_paths)',
};

const RULE_LABEL: Record<string, string> = {
  blocked_command: '차단 명령',
  shell_operator: '셸 연산자',
  not_allowlisted: '허용 목록 밖',
  path_escape: '작업공간 이탈',
  protected_path: '보호 경로',
  secret_detected: '시크릿 감지',
};

function ProposalCard({
  p,
  busy,
  onResolve,
}: {
  p: Proposal;
  busy: boolean;
  onResolve: (approve: boolean) => void;
}) {
  const effect = EFFECT[p.effect];
  return (
    <article className={`proposal is-${p.status} effect-${p.effect}`}>
      <header>
        <span className={`chip chip-${effect.tone}`} title={effect.hint}>
          {effect.label}
        </span>
        <b>{p.title}</b>
        {p.status !== 'pending' && (
          <span className={`chip ${p.status === 'approved' ? 'chip-ok' : ''}`}>
            {p.status === 'approved' ? '승인 · 반영됨' : '반려'}
          </span>
        )}
      </header>
      <p className="proposal-reason">{p.reason}</p>
      {p.change.kind === 'skill' ? (
        <div className="proposal-change">
          <span>
            새 스킬 <code>skills/{p.change.name}/SKILL.md</code>
          </span>
          <small>{p.change.description}</small>
          <details>
            <summary>본문 보기</summary>
            <pre>{p.change.body}</pre>
          </details>
        </div>
      ) : (
        <div className="proposal-change">
          <span>harness.toml · {LIST_LABEL[p.change.list]}</span>
          <code className="diff-add">+ &quot;{p.change.value}&quot;</code>
        </div>
      )}
      {p.status === 'pending' && (
        <footer>
          <small>{p.engine} 이(가) 제안 · 승인하기 전에는 아무것도 바뀌지 않습니다</small>
          <button type="button" className="btn" onClick={() => onResolve(false)} disabled={busy}>
            반려
          </button>
          <button type="button" className="btn btn-primary" onClick={() => onResolve(true)} disabled={busy}>
            승인하고 반영
          </button>
        </footer>
      )}
    </article>
  );
}

export function Insights({
  engines,
  defaultEngine,
  onClose,
  onApplied,
}: {
  engines: EngineInfo[];
  defaultEngine: string;
  onClose: () => void;
  /** 승인으로 스킬이나 하네스가 바뀌었을 때 호출된다. */
  onApplied: () => void;
}) {
  const [stats, setStats] = useState<InsightStats | null>(null);
  const [proposals, setProposals] = useState<Proposal[]>([]);
  const dialog = useDialog<HTMLDivElement>(onClose);
  const [engine, setEngine] = useState(defaultEngine);
  const [drafting, setDrafting] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  useEffect(() => {
    api
      .insights()
      .then((r) => {
        setStats(r.stats);
        setProposals(r.proposals);
      })
      .catch((e: Error) => setError(e.message));
  }, []);

  const propose = async () => {
    setDrafting(true);
    setError(null);
    setNotice(null);
    try {
      const r = await api.propose(engine);
      setProposals(r.proposals);
      const dropped = r.dropped.length > 0 ? ` 안전 검증에서 ${r.dropped.length}건을 걸렀습니다: ${r.dropped.join(' / ')}` : '';
      setNotice(r.created > 0 ? `제안 ${r.created}건을 만들었습니다.${dropped}` : `이번에는 새 제안이 없습니다.${dropped}`);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setDrafting(false);
    }
  };

  const resolve = async (id: string, approve: boolean) => {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      const r = await api.resolveProposal(id, approve);
      setProposals(r.proposals);
      if (approve) {
        setNotice('승인한 변경을 프로젝트에 반영했습니다. 새 대화와 다음 실행부터 적용됩니다.');
        onApplied();
      }
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const pending = proposals.filter((p) => p.status === 'pending');
  const resolved = proposals.filter((p) => p.status !== 'pending');
  const selected = engines.find((e) => e.id === engine);
  const hasEvidence = stats !== null && (stats.blocked.length > 0 || stats.hookFailures.length > 0 || stats.circuitOpens > 0);

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: 대화 상자 바깥을 누르면 닫는 배경이다. 키보드로는 Esc 와 닫기 버튼으로 닫는다
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div ref={dialog} className="modal" role="dialog" aria-modal="true" aria-label="개선 제안">
        <header className="modal-head">
          <div>
            <h2>개선 제안</h2>
            <p>실행 기록의 차단과 검증 실패를 모아, AI 엔진이 스킬과 하네스 규칙의 개선안을 제안합니다. 반영은 승인한 것만 됩니다.</p>
          </div>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            닫기
          </button>
        </header>

        <div className="modal-body">
          <section className="gen-form">
            <div className="field">
              <span>실행 기록에서 찾은 패턴</span>
              {stats === null ? (
                <small>집계하는 중…</small>
              ) : (
                <div className="stat-grid">
                  <div><b>{stats.runs}</b><small>실행·대화</small></div>
                  <div><b>{stats.blocked.reduce((n, b) => n + b.count, 0)}</b><small>차단</small></div>
                  <div><b>{stats.selfHeals}</b><small>자가 수정</small></div>
                  <div><b>{stats.circuitOpens}</b><small>서킷 열림</small></div>
                </div>
              )}
            </div>

            {stats && stats.blocked.length > 0 && (
              <div className="field">
                <span>자주 차단된 행동</span>
                <ul className="evidence">
                  {stats.blocked.map((b) => (
                    <li key={b.rule + b.target}>
                      <i>{b.count}회</i>
                      <div>
                        <code>{b.target}</code>
                        <small>{RULE_LABEL[b.rule] ?? b.rule}</small>
                      </div>
                    </li>
                  ))}
                </ul>
              </div>
            )}
            {stats && stats.hookFailures.length > 0 && (
              <div className="field">
                <span>자주 실패한 검증</span>
                <ul className="evidence">
                  {stats.hookFailures.map((h) => (
                    <li key={h.file + h.message}>
                      <i>{h.count}회</i>
                      <div>
                        <code>{h.file || '(출력)'}</code>
                        <small>{h.message}</small>
                      </div>
                    </li>
                  ))}
                </ul>
              </div>
            )}
            {stats && !hasEvidence && <small>아직 분석할 실패 기록이 없습니다. 대화형 개발이나 SOP 를 몇 번 실행하면 여기에 쌓입니다.</small>}

            <div className="field">
              <span>제안을 만들 AI 엔진</span>
              <div className="field-row">
                <select className="select" value={engine} onChange={(e) => setEngine(e.target.value)} disabled={drafting}>
                  {engines.map((e) => (
                    <option key={e.id} value={e.id}>
                      {e.name}
                      {e.available ? '' : ' (미설치)'}
                    </option>
                  ))}
                </select>
                <button type="button" className="btn btn-primary" onClick={propose} disabled={drafting || !hasEvidence || !selected?.available}>
                  {drafting ? '분석 중…' : '제안 만들기'}
                </button>
              </div>
            </div>
          </section>

          <section className="gen-preview proposals">
            <div className="preview-head">
              <span>승인 대기 {pending.length}건</span>
            </div>
            <div className="proposal-list">
              {pending.length === 0 && (
                <p className="panel-note">
                  승인을 기다리는 제안이 없습니다. 왼쪽에서 "제안 만들기"를 누르면 엔진이 기록을 읽고 개선안을 만듭니다. 규칙을 지우거나
                  셸·다운로드·강제 푸시를 허용하는 제안은 만들어지더라도 검증에서 걸러집니다.
                </p>
              )}
              {pending.map((p) => (
                <ProposalCard key={p.id} p={p} busy={busy} onResolve={(approve) => resolve(p.id, approve)} />
              ))}
              {resolved.length > 0 && <h4>처리한 제안</h4>}
              {resolved.map((p) => (
                <ProposalCard key={p.id} p={p} busy={busy} onResolve={() => {}} />
              ))}
            </div>
          </section>
        </div>

        <footer className="modal-foot">
          <div className="foot-msg">
            {error && <span className="msg-bad">{error}</span>}
            {!error && notice && <span className="msg-ok">{notice}</span>}
          </div>
        </footer>
      </div>
    </div>
  );
}
