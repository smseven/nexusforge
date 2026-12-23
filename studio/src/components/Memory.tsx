'use client';

import { useEffect, useRef, useState } from 'react';

import { api } from '@/lib/api';
import type { MemoryEntry } from '@/lib/types';

const SCOPE_LABEL = { global: '모든 프로젝트', repo: '이 저장소' } as const;

/**
 * 장기 메모리 목록. `version` 이 바뀌면 다시 읽는다. 사람이 항목을 지우거나 범위(모든 프로젝트 ↔ 이 저장소)를 옮길 수 있다.
 * 저장소를 연결한 대화(`runId`)나 적어 둔 저장소 경로(`repoPath`)가 있으면 그 저장소의 메모도 함께 보여 준다.
 */
export function Memory({ version, runId, repoPath }: { version: number; runId: string | null; repoPath: string }) {
  const [entries, setEntries] = useState<MemoryEntry[] | null>(null);
  const [repo, setRepo] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const target = runId ? { run: runId } : { repo: repoPath.trim() || null };

  /** 가장 최근에 보낸 요청의 번호. 실행이나 저장소를 빠르게 바꾸면 앞 요청의 답이 늦게 올 수 있다. 그 답은 버린다. */
  const latest = useRef(0);

  const load = () => {
    const ticket = ++latest.current;
    return api
      .memory(target)
      .then((r) => {
        if (ticket !== latest.current) return;
        setEntries(r.entries);
        setRepo(r.repo);
        setError(null);
      })
      .catch((e: Error) => {
        if (ticket === latest.current) setError(e.message);
      });
  };

  // biome-ignore lint/correctness/useExhaustiveDependencies: version 은 다시 읽을 때를 알리는 값이다. load 는 runId·repoPath 로만 정해진다
  useEffect(() => {
    load();
  }, [version, runId, repoPath]);

  /** 지우기·옮기기를 한 뒤 목록을 다시 읽는다. 그사이 다른 실행으로 옮겼으면 그 실행의 화면에 오류를 띄우지 않는다. */
  const act = (work: Promise<unknown>) => {
    const ticket = latest.current;
    return work.then(load).catch((e: Error) => {
      if (ticket === latest.current) setError(e.message);
    });
  };

  const groups: MemoryEntry['scope'][] = repo ? ['repo', 'global'] : ['global'];

  return (
    <div className="panel-scroll">
      <p className="panel-note">
        에이전트가 다음 대화에서도 지켜야 할 결정 사항과 프로젝트 규칙을 남깁니다. 기존 저장소를 연결한 대화에서는 그 저장소에서만 쓰는 메모로 남겨,
        다른 프로젝트의 규칙과 섞이지 않습니다. 틀렸거나 더는 필요 없는 항목은 지우고, 범위가 맞지 않으면 옮기세요.
      </p>
      {repo && (
        <p className="panel-note">
          저장소: <code>{repo}</code>
        </p>
      )}
      {error && <p className="msg-bad">{error}</p>}
      {entries && entries.length === 0 && (
        <div className="empty">
          <b>아직 기억한 것이 없습니다</b>
          <span>대화에서 "앞으로는 이렇게 해줘"처럼 계속 지킬 규칙을 말하면 에이전트가 기억해 둡니다.</span>
        </div>
      )}
      {entries &&
        entries.length > 0 &&
        groups.map((scope) => {
          const list = entries.filter((m) => m.scope === scope).reverse();
          return (
            <section key={scope}>
              <h4>
                {SCOPE_LABEL[scope]} <small>{list.length}개</small>
              </h4>
              {list.length === 0 && <p className="panel-note">없습니다.</p>}
              {list.map((m) => (
                <div key={m.id} className="memory">
                  <div>
                    <p>{m.text}</p>
                    <small>{new Date(m.ts).toLocaleString('ko-KR')}</small>
                  </div>
                  {repo && (
                    <button type="button"
                      className="btn btn-ghost"
                      onClick={() => act(api.moveMemory(m.id, m.scope, target))}
                      title={scope === 'repo' ? '모든 프로젝트에서 쓰도록 옮깁니다.' : '이 저장소에서만 쓰도록 옮깁니다.'}
                    >
                      {scope === 'repo' ? '전역으로' : '이 저장소로'}
                    </button>
                  )}
                  <button type="button" className="btn btn-ghost" onClick={() => act(api.forget(m.id, m.scope, target))} aria-label={`메모 지우기: ${m.text}`}>
                    지우기
                  </button>
                </div>
              ))}
            </section>
          );
        })}
    </div>
  );
}
