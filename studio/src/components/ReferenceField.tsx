'use client';

import { useEffect, useState } from 'react';

import { api } from '@/lib/api';
import type { ReferenceCheck, ReferenceDemoted, ReferenceSkipped } from '@/lib/types';

const STORE_KEY = 'nexusforge.reference';

export const HELP = '`항상` 폴더에 둔 문서는 매번 참고하고, 나머지는 에이전트가 필요할 때 읽습니다.';

export const DEMOTE_REASON: Record<ReferenceDemoted['reason'], string> = {
  chars: '2만 자 초과',
  media: '한 번에 넘길 수 있는 자료 한도 초과',
  engine: '이 엔진은 받지 않음',
};

export const SKIP_REASON: Record<ReferenceSkipped['reason'], string> = {
  format: '읽을 수 없는 형식',
  size: '너무 큼',
  protected: '보호 경로',
  broken: '열 수 없는 파일',
  encrypted: '암호가 걸린 문서',
  limit: '500개 초과',
};

/** 지난번에 고른 참조 문서 폴더. 브리프와 따로 기억한다. */
export function loadReferencePath(): string {
  try {
    return localStorage.getItem(STORE_KEY) ?? '';
  } catch {
    return '';
  }
}

export function saveReferencePath(path: string) {
  try {
    if (path.trim()) localStorage.setItem(STORE_KEY, path.trim());
    else localStorage.removeItem(STORE_KEY);
  } catch {
    // 저장하지 못해도 이번 실행에는 쓸 수 있다.
  }
}

export type ReferenceState =
  | { path: string; state: 'checking' }
  | { path: string; state: 'bad'; error: string }
  | { path: string; state: 'ok'; check: ReferenceCheck };

/** 고른 폴더를 시작하기 전에 확인해 둔다. 엔진에 따라 PDF·이미지를 받는지가 달라 엔진이 바뀌면 다시 확인한다. */
export function useReferenceCheck(path: string, engine: string, enabled: boolean): ReferenceState | null {
  const [result, setResult] = useState<ReferenceState | null>(null);
  useEffect(() => {
    const trimmed = path.trim();
    if (!trimmed || !enabled) {
      setResult(null);
      return;
    }
    let stale = false;
    setResult({ path: trimmed, state: 'checking' });
    const timer = setTimeout(() => {
      api
        .checkReference(trimmed, engine || undefined)
        .then((check) => !stale && setResult({ path: trimmed, state: 'ok', check }))
        .catch((e: Error) => !stale && setResult({ path: trimmed, state: 'bad', error: e.message }));
    }, 500);
    return () => {
      stale = true;
      clearTimeout(timer);
    };
  }, [path, engine, enabled]);
  return result;
}

/** 폴더 찾아보기 버튼의 아이콘 */
export function FolderIcon() {
  return (
    <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
      <path d="M3 7a2 2 0 0 1 2-2h4l2 2.5h8a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
    </svg>
  );
}

export function ReferenceField({
  value,
  onChange,
  onBrowse,
  disabled,
}: {
  value: string;
  onChange: (path: string) => void;
  onBrowse: () => void;
  disabled: boolean;
}) {
  return (
    <div className="repo-field reference-field">
      <input
        className="goal repo-input"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        placeholder="참조 문서 폴더 (선택)"
        title={`기획서, 명세 같은 참조 문서를 모아 둔 폴더를 적거나 찾아보기로 고릅니다. ${HELP} 문서는 읽기만 하고 작업 폴더에 복사하지 않습니다.`}
        aria-label="참조 문서 폴더"
        disabled={disabled}
      />
      <button type="button" className="btn" onClick={onBrowse} disabled={disabled} title="이 PC 의 폴더를 둘러보고 참조 문서 폴더를 고릅니다." aria-label="참조 문서 폴더 찾아보기">
        <FolderIcon />
      </button>
    </div>
  );
}

/** 참조 문서 폴더를 확인한 결과: 몇 개를 어떻게 참조하는지, 옮겨지거나 제외되는 문서가 무엇인지. */
export function ReferenceBadge({ result, simulated, path }: { result: ReferenceState | null; simulated: boolean; path: string }) {
  if (simulated && path.trim()) {
    return (
      <span className="badge-repo is-checking" role="status" title="AI 엔진을 고르면 참조 문서를 씁니다.">
        시뮬레이션에서는 참조 문서를 쓰지 않습니다
      </span>
    );
  }
  if (!result) return null;
  if (result.state === 'checking') return <span className="badge-repo is-checking">참조 문서 확인 중…</span>;
  if (result.state === 'bad') {
    return (
      <span className="badge-repo is-bad" title={result.error} role="status">
        참조 문서 폴더를 쓸 수 없습니다 · {result.error}
      </span>
    );
  }
  const { check } = result;
  const skipped = check.skipped.length + check.skippedMore;
  return (
    <span className="badge-reference" role="status" title={HELP}>
      <span className="badge-repo">
        항상 참조 {check.always}개({check.alwaysChars.toLocaleString()}자) · 필요 시 참조 {check.onDemand}개 · 제외 {skipped}개
      </span>
      {check.demoted.length > 0 && (
        <span className="badge-repo is-warn">
          항상 참조 중 {check.demoted.length}개는 필요 시 참조로 옮겨집니다:{' '}
          {check.demoted.map((d) => `${d.path}(${DEMOTE_REASON[d.reason]})`).join(', ')}
        </span>
      )}
      {skipped > 0 && (
        <details className="reference-skipped">
          <summary>제외 {skipped}개</summary>
          <ul>
            {check.skipped.map((s) => (
              <li key={s.path}>
                <code>{s.path}</code> {SKIP_REASON[s.reason]}
              </li>
            ))}
            {check.skippedMore > 0 && <li>외 {check.skippedMore}개</li>}
          </ul>
        </details>
      )}
    </span>
  );
}
