'use client';

import { useEffect, useState } from 'react';

import { api } from '@/lib/api';
import type { Generated, HarnessConfig, HarnessPreset } from '@/lib/types';
import { copyText, useDialog } from '@/lib/ui';

import { FolderPicker } from './FolderPicker';

export type Level = 'relaxed' | 'standard' | 'strict';

const LEVELS: { id: Level; name: string; hint: string }[] = [
  { id: 'relaxed', name: '기본', hint: '검증 훅 통과만 요구' },
  { id: 'standard', name: '표준', hint: '프리셋 기준 그대로' },
  { id: 'strict', name: '엄격', hint: '무인 실행용, 원격 반영 차단' },
];

export interface AppliedHarness {
  toml: string;
  label: string;
  config: HarnessConfig;
  /** SOP 의 권장 프리셋으로 자동 적용했으면 그 SOP id. 사용자가 직접 고른 하네스는 비어 있다. */
  fromSop?: string;
  /** 연결할 저장소에서 감지한 스택으로 적용한 것이면 그 저장소 경로 */
  fromRepo?: string;
}

export function HarnessGenerator({
  presets,
  onApply,
  onClose,
}: {
  presets: HarnessPreset[];
  onApply: (h: AppliedHarness) => void;
  onClose: () => void;
}) {
  const [path, setPath] = useState('');
  const [chosen, setChosen] = useState<string[]>(presets[0] ? [presets[0].id] : []);
  const [level, setLevel] = useState<Level>('standard');
  const [coverage, setCoverage] = useState('');
  const [result, setResult] = useState<Generated | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [hasHarness, setHasHarness] = useState(false);
  const [confirmOverwrite, setConfirmOverwrite] = useState(false);
  const [picking, setPicking] = useState(false);
  const dialog = useDialog<HTMLDivElement>(onClose);

  // 선택이 바뀔 때마다 미리보기를 다시 만든다.
  useEffect(() => {
    if (chosen.length === 0) {
      setResult(null);
      setError(null);
      return;
    }
    let stale = false;
    const min = coverage.trim() === '' ? undefined : Number(coverage);
    api
      .generate(chosen, level, Number.isFinite(min) ? min : undefined)
      .then((g) => {
        if (!stale) {
          setResult(g);
          setError(null);
        }
      })
      .catch((e: Error) => {
        if (!stale) setError(e.message);
      });
    return () => {
      stale = true;
    };
  }, [chosen, level, coverage]);

  const toggle = (id: string) =>
    setChosen((list) => (list.includes(id) ? list.filter((x) => x !== id) : [...list, id]));

  const detect = async (target = path) => {
    setNotice(null);
    setError(null);
    try {
      const found = await api.detect(target);
      setHasHarness(found.hasHarness);
      setConfirmOverwrite(false);
      if (found.presets.length > 0) {
        setChosen(found.presets);
        setNotice(`감지한 스택: ${found.stacks.join(', ')}. 맞는 프리셋을 선택했습니다.`);
      } else {
        setNotice('알려진 스택 표식 파일을 찾지 못했습니다. 프리셋을 직접 고르세요.');
      }
    } catch (e) {
      setError((e as Error).message);
    }
  };

  const save = async () => {
    if (!result) return;
    setNotice(null);
    setError(null);
    if (hasHarness && !confirmOverwrite) {
      setConfirmOverwrite(true);
      return;
    }
    try {
      const saved = await api.save(path, result.toml, hasHarness && confirmOverwrite);
      setNotice(`저장했습니다: ${saved.path}`);
      setHasHarness(true);
      setConfirmOverwrite(false);
    } catch (e) {
      const message = (e as Error).message;
      if (message.includes('이미 harness.toml')) {
        setHasHarness(true);
        setConfirmOverwrite(true);
      } else {
        setError(message);
      }
    }
  };

  const copy = async () => {
    if (!result) return;
    const ok = await copyText(result.toml);
    setNotice(ok ? '클립보드에 복사했습니다.' : '복사하지 못했습니다(브라우저가 클립보드 쓰기를 막았습니다). 위의 내용을 직접 선택해 복사하세요.');
  };

  const levelName = LEVELS.find((l) => l.id === level)?.name ?? '';
  const label = `${chosen.map((id) => presets.find((p) => p.id === id)?.name ?? id).join(' + ')} · ${levelName}`;

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: 대화 상자 바깥을 누르면 닫는 배경이다. 키보드로는 Esc 와 닫기 버튼으로 닫는다
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div ref={dialog} className="modal" role="dialog" aria-modal="true" aria-label="하네스 생성기">
        <header className="modal-head">
          <div>
            <h2>하네스 생성기</h2>
            <p>스택과 수준을 고르면 가드레일, 검증 훅, 완료 조건을 담은 harness.toml 을 만듭니다.</p>
          </div>
          <button type="button" className="btn btn-ghost" onClick={onClose} aria-label="닫기">
            닫기
          </button>
        </header>

        <div className="modal-body">
          <section className="gen-form">
            <label className="field">
              <span>프로젝트 폴더 (선택)</span>
              <div className="field-row">
                <input
                  value={path}
                  onChange={(e) => {
                    setPath(e.target.value);
                    setConfirmOverwrite(false);
                  }}
                  placeholder="예: D:\work\my-service"
                  spellCheck={false}
                />
                <button
                  type="button"
                  className="btn"
                  onClick={(e) => {
                    e.preventDefault();
                    setPicking(true);
                  }}
                  title="이 PC 의 폴더를 둘러보고 프로젝트 폴더를 고릅니다."
                  aria-label="프로젝트 폴더 찾아보기"
                >
                  찾아보기
                </button>
                <button type="button" className="btn" onClick={() => void detect()} disabled={!path.trim()}>
                  스택 감지
                </button>
              </div>
            </label>

            <div className="field">
              <span>스택 프리셋</span>
              <div className="preset-list">
                {presets.map((p) => (
                  <label key={p.id} className={`preset${chosen.includes(p.id) ? ' is-on' : ''}`}>
                    <input type="checkbox" checked={chosen.includes(p.id)} onChange={() => toggle(p.id)} />
                    <div>
                      <b>{p.name}</b>
                      <small>{p.description}</small>
                    </div>
                  </label>
                ))}
              </div>
            </div>

            <div className="field">
              <span>수준</span>
              <div className="segmented">
                {LEVELS.map((l) => (
                  <button type="button" key={l.id} className={level === l.id ? 'is-on' : ''} onClick={() => setLevel(l.id)}>
                    <b>{l.name}</b>
                    <small>{l.hint}</small>
                  </button>
                ))}
              </div>
            </div>

            <label className="field">
              <span>커버리지 기준 % (비우면 수준에 따름)</span>
              <input
                value={coverage}
                onChange={(e) => setCoverage(e.target.value.replace(/[^\d.]/g, ''))}
                placeholder="예: 85"
                inputMode="decimal"
                disabled={level === 'relaxed'}
              />
            </label>
          </section>

          <section className="gen-preview">
            <div className="preview-head">
              <span>harness.toml 미리보기</span>
              <button type="button" className="btn btn-ghost" onClick={copy} disabled={!result}>
                복사
              </button>
            </div>
            <pre className="toml">{result ? result.toml : '프리셋을 하나 이상 고르세요.'}</pre>
            {result && result.notes.length > 0 && (
              <ul className="notes">
                {result.notes.map((n, i) => (
                  <li key={i}>{n}</li>
                ))}
              </ul>
            )}
          </section>
        </div>

        <footer className="modal-foot">
          <div className="foot-msg">
            {error && <span className="msg-bad">{error}</span>}
            {!error && confirmOverwrite && (
              <span className="msg-warn">이 폴더에 이미 harness.toml 이 있습니다. 한 번 더 누르면 덮어씁니다.</span>
            )}
            {!error && !confirmOverwrite && notice && <span className="msg-ok">{notice}</span>}
          </div>
          <button type="button" className="btn" onClick={save} disabled={!result || !path.trim()}>
            {confirmOverwrite ? '덮어쓰기' : '프로젝트에 저장'}
          </button>
          <button type="button"
            className="btn btn-primary"
            disabled={!result}
            onClick={() => result && onApply({ toml: result.toml, label, config: result.config })}
          >
            이 하네스 적용
          </button>
        </footer>
      </div>
      {picking && (
        <FolderPicker
          title="프로젝트 폴더 고르기"
          initial={path}
          wantRepo={false}
          onPick={(picked) => {
            setPath(picked);
            setConfirmOverwrite(false);
            setPicking(false);
            // 고른 폴더의 스택을 바로 감지해 맞는 프리셋을 골라 준다.
            void detect(picked);
          }}
          onClose={() => setPicking(false)}
        />
      )}
    </div>
  );
}
