'use client';

import { useEffect, useState } from 'react';

import { api } from '@/lib/api';
import type { MemoryEntry } from '@/lib/types';

/** 장기 메모리 목록. `version` 이 바뀌면 다시 읽는다. 사람이 항목을 지울 수 있다. */
export function Memory({ version }: { version: number }) {
  const [entries, setEntries] = useState<MemoryEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = () =>
    api
      .memory()
      .then((r) => {
        setEntries(r.entries);
        setError(null);
      })
      .catch((e: Error) => setError(e.message));

  useEffect(() => {
    load();
  }, [version]);

  const forget = (id: string) =>
    api
      .forget(id)
      .then(load)
      .catch((e: Error) => setError(e.message));

  return (
    <div className="panel-scroll">
      <p className="panel-note">
        에이전트가 다음 대화에서도 지켜야 할 결정 사항과 프로젝트 규칙을 여기에 남깁니다. 모든 새 대화의 시작에 함께 전달되며,
        틀렸거나 더는 필요 없는 항목은 지울 수 있습니다.
      </p>
      {error && <p className="msg-bad">{error}</p>}
      {entries && entries.length === 0 && (
        <div className="empty">
          <b>아직 기억한 것이 없습니다</b>
          <span>대화에서 "앞으로는 이렇게 해줘"처럼 계속 지킬 규칙을 말하면 에이전트가 기억해 둡니다.</span>
        </div>
      )}
      {entries
        ?.slice()
        .reverse()
        .map((m) => (
          <div key={m.id} className="memory">
            <div>
              <p>{m.text}</p>
              <small>{new Date(m.ts).toLocaleString('ko-KR')}</small>
            </div>
            <button className="btn btn-ghost" onClick={() => forget(m.id)} aria-label={`메모 지우기: ${m.text}`}>
              지우기
            </button>
          </div>
        ))}
    </div>
  );
}
