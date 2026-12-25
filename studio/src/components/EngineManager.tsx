'use client';

import { useState } from 'react';

import { api } from '@/lib/api';
import type { EngineCheck, EngineErrorKind, EngineInfo } from '@/lib/types';
import { useDialog } from '@/lib/ui';

export const ERROR_LABEL: Record<EngineErrorKind, string> = {
  timeout: '시간 초과',
  login: '로그인 필요',
  limit: '사용량 한도',
  spawn: 'CLI 실행 불가',
  output: '답 형식 오류',
  other: '기타 오류',
};

/** 엔진 하나의 점검 결과 */
function CheckResult({ engine, result }: { engine: EngineInfo; result: EngineCheck }) {
  const rows: [string, boolean, string][] = [
    ['CLI 설치', result.installed, result.installed ? (result.version ?? '버전을 읽지 못했습니다') : 'PATH 에서 찾을 수 없습니다'],
    [
      '시험 호출',
      result.ok,
      result.ok
        ? `${(result.durationMs / 1000).toFixed(1)}초 만에 답했습니다`
        : `${result.errorKind ? ERROR_LABEL[result.errorKind] : '실패'} · ${result.error ?? ''}`,
    ],
  ];
  if (result.ok) {
    rows.push(
      !result.model
        ? ['최신 모델', false, 'CLI 출력에서 쓴 모델을 찾지 못했습니다']
        : result.addedModel
          ? ['최신 모델', true, `${result.model} · 목록에 없어 맨 앞에 추가했습니다`]
          : result.modelListed
            ? ['최신 모델', true, `${result.model} · 목록에 있습니다`]
            : ['최신 모델', false, `${result.model} · 목록에 더하지 못했습니다${result.modelError ? ` (${result.modelError})` : ''}`],
    );
  }
  return (
    <div className="engine-check">
      {rows.map(([label, ok, detail]) => (
        <span key={label} className={`tl-check ${ok ? 'ok' : 'bad'}`}>
          {ok ? '✓' : '✗'} {label} <small>{detail}</small>
        </span>
      ))}
      {!result.ok && engine.loginHint && (result.errorKind === 'login' || !result.installed) && <small className="msg-warn">{engine.loginHint}</small>}
    </div>
  );
}

/**
 * 엔진 점검과 모델 관리. 점검은 CLI 설치 여부, 버전, 짧은 시험 호출(구독 사용량을 조금 쓴다)을 보고,
 * 시험 호출에서 CLI 가 쓴 기본 모델이 목록에 없으면 서버가 목록 맨 앞에 더한다. CLI 를 올리면 새 기본 모델을 따라간다.
 * 모델은 engines.toml 을 열지 않고 추가·삭제한다. 엔진을 부르는 명령은 여기서 바꿀 수 없다.
 */
export function EngineManager({ engines, onChanged, onClose }: { engines: EngineInfo[]; onChanged: () => void; onClose: () => void }) {
  const dialog = useDialog<HTMLDivElement>(onClose);
  const [results, setResults] = useState<Record<string, EngineCheck>>({});
  const [checking, setChecking] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [draft, setDraft] = useState<Record<string, { id: string; name: string; description: string }>>({});
  const [busy, setBusy] = useState(false);

  const check = async (id: string) => {
    setChecking(id);
    setError(null);
    try {
      const result = await api.checkEngine(id);
      setResults((r) => ({ ...r, [id]: result }));
      if (result.addedModel) onChanged();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setChecking(null);
    }
  };

  const act = async (work: Promise<unknown>, after?: () => void) => {
    setBusy(true);
    setError(null);
    try {
      await work;
      after?.();
      onChanged();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: 대화 상자 바깥을 누르면 닫는 배경이다. 키보드로는 Esc 와 닫기 버튼으로 닫는다
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div ref={dialog} className="modal" role="dialog" aria-modal="true" aria-label="엔진 점검">
        <header className="modal-head">
          <div>
            <h2>엔진 점검 · 모델</h2>
            <p>
              엔진 CLI 가 설치돼 있는지, 구독 계정으로 실제 답을 받는지, CLI 의 최신 기본 모델이 목록에 있는지 확인합니다. 목록에 없는 기본 모델은
              맨 앞에 추가합니다. 시험 호출은 짧은 질문 하나라 사용량을 조금 씁니다.
            </p>
          </div>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            닫기
          </button>
        </header>
        <div className="history">
          {error && <p className="msg-bad">{error}</p>}
          {engines.length === 0 && <p className="panel-note">engines.toml 에 등록된 엔진이 없습니다.</p>}
          {engines.map((engine) => {
            const add = draft[engine.id] ?? { id: '', name: '', description: '' };
            const setAdd = (patch: Partial<typeof add>) => setDraft((d) => ({ ...d, [engine.id]: { ...add, ...patch } }));
            return (
              <section key={engine.id} className="engine-card">
                <div className="engine-card-head">
                  <div>
                    <b>{engine.name}</b>
                    <small>{engine.description}</small>
                  </div>
                  <button type="button" className="btn" onClick={() => void check(engine.id)} disabled={checking !== null}>
                    {checking === engine.id ? '점검 중…' : '점검'}
                  </button>
                </div>
                {results[engine.id] && <CheckResult engine={engine} result={results[engine.id]} />}
                {engine.models.length > 0 && (
                  <ul className="model-list" aria-label={`${engine.name} 모델`}>
                    {engine.models.map((m) => (
                      <li key={m.id}>
                        <code>{m.id}</code>
                        <span>{m.name}</span>
                        <button type="button"
                          className="btn btn-ghost"
                          disabled={busy}
                          onClick={() => void act(api.removeModel(engine.id, m.id))}
                          aria-label={`${m.name} 모델 빼기`}
                        >
                          빼기
                        </button>
                      </li>
                    ))}
                  </ul>
                )}
                {engine.modelArg ? (
                  <form
                    className="model-add"
                    onSubmit={(e) => {
                      e.preventDefault();
                      void act(api.addModel(engine.id, { ...add, description: add.description || undefined }), () => setAdd({ id: '', name: '', description: '' }));
                    }}
                  >
                    <input className="goal" value={add.id} onChange={(e) => setAdd({ id: e.target.value })} placeholder="모델 id (CLI 에 넘기는 값)" aria-label={`${engine.name} 새 모델 id`} spellCheck={false} />
                    <input className="goal" value={add.name} onChange={(e) => setAdd({ name: e.target.value })} placeholder="보여 줄 이름" aria-label={`${engine.name} 새 모델 이름`} />
                    <input className="goal" value={add.description} onChange={(e) => setAdd({ description: e.target.value })} placeholder="설명 (선택)" aria-label={`${engine.name} 새 모델 설명`} />
                    <button className="btn" type="submit" disabled={busy || !add.id.trim() || !add.name.trim()}>
                      모델 추가
                    </button>
                  </form>
                ) : null}
              </section>
            );
          })}
          <p className="panel-note">
            모델 목록은 engines.toml 의 <code>[[engine.model]]</code> 에 저장합니다. 모델 옵션(model_arg)이 없는 엔진에는 추가할 수 없습니다. 추가한 모델이 요금제나 CLI 버전 때문에 안 되면 점검의 시험 호출로 확인하세요. 새 모델이 나오면 CLI 를 최신 버전으로 올린 뒤 점검하면 목록에 들어옵니다.
          </p>
        </div>
      </div>
    </div>
  );
}
