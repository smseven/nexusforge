'use client';

import { useCallback, useEffect, useRef, useState } from 'react';

import { api } from '@/lib/api';
import type { PreviewInfo } from '@/lib/types';

const STATE_LABEL: Record<string, string> = {
  starting: '시작하는 중',
  ready: '실행 중',
  exited: '끝남',
  failed: '응답 없음',
  stopped: '멈춤',
};

/**
 * 개발 중인 앱의 미리보기. 하네스의 `[preview] command` 로 띄운 개발 서버를 화면 안에 보여 준다.
 * 서버는 사람이 "미리보기 시작"을 눌렀을 때만 뜨고, 탭을 옮겨도 멈추지 않는다.
 * `version` 이 바뀌면(에이전트가 파일을 고치면) 화면을 다시 읽는다.
 */
export function Preview({ runId, version }: { runId: string | null; version: number }) {
  const [info, setInfo] = useState<PreviewInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [showLog, setShowLog] = useState(false);
  const [frameKey, setFrameKey] = useState(0);
  const logRef = useRef<HTMLPreElement>(null);

  const load = useCallback(() => {
    if (!runId) return Promise.resolve();
    return api
      .preview(runId)
      .then((r) => {
        setInfo(r);
        setError(null);
      })
      .catch((e: Error) => setError(e.message));
  }, [runId]);

  useEffect(() => {
    setInfo(null);
    setError(null);
    setShowLog(false);
    void load();
  }, [load]);

  const state = info?.status?.state ?? null;
  // 시작하는 중에는 자주, 돌고 있을 때는 끝났는지 가끔 확인한다.
  useEffect(() => {
    if (state !== 'starting' && state !== 'ready') return;
    const timer = setInterval(() => void load(), state === 'starting' ? 1000 : 4000);
    return () => clearInterval(timer);
  }, [state, load]);

  // 에이전트가 파일을 고치면 화면을 다시 읽는다. 처음 그릴 때는 건너뛴다.
  const seen = useRef(version);
  useEffect(() => {
    if (seen.current === version) return;
    seen.current = version;
    if (state === 'ready') setFrameKey((k) => k + 1);
  }, [version, state]);

  // 서버가 끝나거나 응답하지 않으면 출력을 펼쳐 이유를 보여 준다.
  useEffect(() => {
    if (state === 'exited' || state === 'failed') setShowLog(true);
  }, [state]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: 출력이 늘거나 출력 칸을 펼 때마다 맨 아래로 내린다. 둘 다 그때를 알리는 값이다
  useEffect(() => {
    const el = logRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [info?.status?.log, showLog]);

  const act = (call: (id: string) => Promise<PreviewInfo>) => {
    if (!runId) return;
    setBusy(true);
    call(runId)
      .then((r) => {
        setInfo(r);
        setError(null);
      })
      .catch((e: Error) => setError(e.message))
      .finally(() => setBusy(false));
  };

  if (!runId) {
    return (
      <div className="preview">
        <div className="empty">
          <b>아직 미리 볼 앱이 없습니다</b>
          <span>대화나 SOP 를 시작하면 작업 폴더가 만들어지고, 거기서 만든 앱을 여기서 띄워 볼 수 있습니다.</span>
        </div>
      </div>
    );
  }

  if (info && !info.configured) {
    return (
      <div className="preview">
        <div className="empty">
          <b>이 실행의 하네스에 미리보기 명령이 없습니다</b>
          <span>
            harness.toml 에 <code>[preview]</code> 를 적고 새 대화나 실행을 시작하세요. <code>{'{port}'}</code>·<code>{'{host}'}</code> 는 하네스가 채웁니다.
          </span>
          <pre className="preview-example">{'[preview]\ncommand = "npm install && npx next dev -p {port} -H {host}"'}</pre>
        </div>
      </div>
    );
  }

  const status = info?.status ?? null;
  const running = state === 'starting' || state === 'ready';
  return (
    <div className="preview">
      <div className="preview-bar">
        <span className={`preview-state ps-${state ?? 'idle'}`}>
          <i />
          {state ? STATE_LABEL[state] : '꺼짐'}
        </span>
        {status && running ? (
          <a className="preview-url" href={status.url} target="_blank" rel="noreferrer" title="새 창에서 열기">
            {status.url}
          </a>
        ) : (
          <code className="preview-cmd" title="하네스의 [preview] 명령">
            {info?.command ?? ''}
          </code>
        )}
        {info?.runtime === 'host' && (
          <span className="badge-sim" title="하네스의 sandbox.runtime 이 host 라 이 PC 에서 직접 실행합니다. 컨테이너 격리가 없습니다.">
            이 PC 에서 실행
          </span>
        )}
        <div className="preview-actions">
          {state === 'ready' && (
            <button type="button" className="btn btn-ghost" onClick={() => setFrameKey((k) => k + 1)} title="화면 다시 읽기">
              새로 고침
            </button>
          )}
          {status && (
            <button type="button" className={`btn btn-ghost${showLog ? ' is-on' : ''}`} onClick={() => setShowLog((v) => !v)} aria-pressed={showLog}>
              서버 출력
            </button>
          )}
          {running ? (
            <button type="button" className="btn" onClick={() => act(api.stopPreview)} disabled={busy}>
              멈춤
            </button>
          ) : (
            <button type="button" className="btn btn-primary" onClick={() => act(api.startPreview)} disabled={busy || !info}>
              {busy ? '띄우는 중…' : status ? '다시 시작' : '미리보기 시작'}
            </button>
          )}
        </div>
      </div>
      {error && <p className="msg-bad preview-msg">{error}</p>}
      {status?.message && <p className={`preview-msg ${state === 'stopped' ? 'panel-note' : 'msg-bad'}`}>{status.message}</p>}
      <div className="preview-body">
        {state === 'ready' && status ? (
          <iframe
            key={frameKey}
            className="preview-frame"
            src={status.url}
            title="개발 중인 앱 미리보기"
            sandbox="allow-scripts allow-forms allow-same-origin allow-popups allow-modals"
          />
        ) : (
          <div className="empty">
            {state === 'starting' ? (
              <>
                <b>개발 서버가 응답하기를 기다리는 중입니다</b>
                <span>처음에는 패키지 설치와 컴파일로 시간이 걸릴 수 있습니다. 진행 상황은 서버 출력에서 볼 수 있습니다.</span>
              </>
            ) : (
              <>
                <b>개발 중인 앱을 여기서 띄워 봅니다</b>
                <span>
                  "미리보기 시작"을 누르면 하네스의 미리보기 명령으로 작업 폴더의 앱을 띄웁니다. 에이전트가 파일을 고치면 화면을 다시 읽습니다.
                </span>
              </>
            )}
          </div>
        )}
        {showLog && status && (
          <pre ref={logRef} className="preview-log" role="log" aria-label="미리보기 서버 출력">
            {status.log || '(아직 출력이 없습니다)'}
          </pre>
        )}
      </div>
    </div>
  );
}
