'use client';

import { useEffect, useState } from 'react';

import { api } from '@/lib/api';
import { copyText } from '@/lib/ui';
import type { ReviewView } from '@/lib/runState';
import type { RepoChanges } from '@/lib/types';

import { FindingList } from './Timeline';

const STATUS_LABEL: Record<string, string> = { A: '추가', M: '수정', D: '삭제', T: '종류 변경' };
const SECRET_LABEL: Record<string, string> = {
  aws_access_key: 'AWS 액세스 키',
  api_key: 'API 키',
  private_key: '개인 키',
  hardcoded_secret: '코드에 적힌 비밀값',
};

function diffLineClass(line: string): string {
  if (line.startsWith('+++') || line.startsWith('---') || line.startsWith('diff ') || line.startsWith('index ')) return 'df-meta';
  if (line.startsWith('@@')) return 'df-hunk';
  if (line.startsWith('+')) return 'df-add';
  if (line.startsWith('-')) return 'df-del';
  return '';
}

/** unified diff 를 줄마다 색을 입혀 보여 준다. */
export function DiffView({ diff, truncated, note = '' }: { diff: string; truncated: boolean; note?: string }) {
  return (
    <>
      <pre className="file-content diff" role="document" aria-label="변경 내용">
        {diff.split('\n').map((line, i) => (
          <span key={i} className={diffLineClass(line)}>
            {line}
            {'\n'}
          </span>
        ))}
      </pre>
      {truncated && <p className="panel-note">변경이 커서 앞부분만 표시했습니다. {note}</p>}
    </>
  );
}

/**
 * 기존 저장소에서 가져온 작업 폴더의 변경을 보여 주고, 사람이 확인한 뒤 결과 브랜치에 커밋한다.
 * `version` 이 바뀌면 변경을 다시 읽는다. 커밋은 이 화면의 버튼으로만 일어난다.
 */
export function Changes({
  runId,
  version,
  busy,
  defaultMessage,
  commits,
  reviews = [],
}: {
  runId: string;
  version: number;
  busy: boolean;
  defaultMessage: string;
  commits: { commit: string; files: number; message: string }[];
  /** 이 실행의 리뷰 게이트마다 마지막 결과. P1 이 남았으면 사람의 확인 표시 없이는 커밋 버튼이 잠긴다. */
  reviews?: ReviewView[];
}) {
  const [data, setData] = useState<RepoChanges | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [message, setMessage] = useState('');
  const [committing, setCommitting] = useState(false);
  const [reload, setReload] = useState(0);
  const [copied, setCopied] = useState<'idle' | 'done' | 'failed'>('idle');
  // 시크릿 경고를 확인했다는 표시. 확인한 내용(tree)이 바뀌면 다시 확인해야 한다.
  const [reviewedTree, setReviewedTree] = useState<string | null>(null);
  // 해결되지 않은 P1 지적을 확인했다는 표시. 확인한 내용(tree)이 바뀌면 다시 확인해야 한다.
  const [p1Tree, setP1Tree] = useState<string | null>(null);

  // biome-ignore lint/correctness/useExhaustiveDependencies: version·busy·reload 는 다시 읽을 때를 알리는 값이다(파일이 바뀜, 에이전트가 멈춤, 커밋 뒤)
  useEffect(() => {
    let stale = false;
    api
      .changes(runId)
      .then((r) => {
        if (stale) return;
        setData(r);
        setError(null);
      })
      .catch((e: Error) => !stale && setError(e.message));
    return () => {
      stale = true;
    };
  }, [runId, version, busy, reload]);

  const commit = async () => {
    if (!data) return;
    setCommitting(true);
    setError(null);
    try {
      await api.commit(runId, message.trim() || defaultMessage, data.changes.tree, reviewedTree === data.changes.tree);
      setMessage('');
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setCommitting(false);
      setReload((n) => n + 1);
    }
  };

  if (!data) {
    return <div className="files">{error ? <p className="msg-bad">{error}</p> : <p className="panel-note">변경을 읽는 중…</p>}</div>;
  }

  const { repo, changes } = data;
  const working = busy || data.busy;
  const last = commits[commits.length - 1];
  const secretsReviewed = reviewedTree === changes.tree;
  const needsReview = changes.secretsTotal > 0 && !secretsReviewed;
  const openP1 = reviews.filter((r) => r.blocking > 0);
  const p1Acknowledged = p1Tree === changes.tree;
  const needsP1 = openP1.length > 0 && !p1Acknowledged;
  const followUps = reviews.flatMap((r) => r.findings.filter((f) => f.priority !== 'P1'));
  const appendFollowUps = () => {
    const lines = followUps.map((f) => `- [${f.priority}] ${f.path ? `${f.path}${f.line ? `:${f.line}` : ''} ` : ''}${f.message}`);
    const base = message.trim() || defaultMessage;
    setMessage(`${base}\n\n리뷰 후속 항목:\n${lines.join('\n')}`);
  };

  return (
    <div className="files changes">
      <dl className="rules">
        <dt>저장소</dt>
        <dd><code className="rule">{repo.source}</code></dd>
        <dt>가져온 지점</dt>
        <dd>
          <code className="rule">{repo.baseBranch ? `${repo.baseBranch} @ ` : ''}{repo.base.slice(0, 12)}</code>
        </dd>
        <dt>결과 브랜치</dt>
        <dd><code className="rule ok">{repo.branch}</code></dd>
      </dl>
      {repo.dirty > 0 && (
        <p className="panel-note changes-warn">
          가져올 때 원본에 커밋되지 않은 변경이 {repo.dirty}개 있었습니다. 그 변경은 작업 폴더에 들어 있지 않습니다.
        </p>
      )}
      <p className="panel-note">
        에이전트는 커밋할 수 없습니다. 아래 변경을 확인하고 커밋하면 원본 저장소의 <code>{repo.branch}</code> 브랜치에만 올라갑니다.
        원본의 현재 브랜치와 작업 트리는 바뀌지 않고, push 와 병합은 직접 합니다.
      </p>

      {last && (
        <div className="changes-done">
          <b>커밋했습니다</b>
          <span>
            <code>{last.commit.slice(0, 12)}</code> · 파일 {last.files}개 · {last.message.split(/\r?\n/)[0]}
          </span>
          <span className="changes-next">
            반영하려면 원본 저장소에서 <code>git merge {repo.branch}</code>
            <button
              type="button"
              className="link"
              onClick={() => {
                void copyText(`git -C "${repo.source}" merge ${repo.branch}`).then((ok) => setCopied(ok ? 'done' : 'failed'));
              }}
              title="원본 저장소 경로를 포함한 병합 명령을 복사합니다."
            >
              {copied === 'done' ? '복사했습니다' : copied === 'failed' ? '복사하지 못했습니다 · 직접 선택해 복사하세요' : '명령 복사'}
            </button>
          </span>
        </div>
      )}
      {error && <p className="msg-bad">{error}</p>}

      <h4>커밋하지 않은 변경 {changes.files.length}개</h4>
      {changes.files.length === 0 ? (
        <p className="panel-note">{working ? '에이전트가 작업 중입니다.' : changes.committed ? '모두 커밋했습니다.' : '아직 바뀐 파일이 없습니다.'}</p>
      ) : (
        <>
          <ul className="file-list change-list">
            {changes.files.map((f) => (
              <li key={f.path}>
                <span className={`change-status cs-${f.status}`}>{STATUS_LABEL[f.status] ?? f.status}</span>
                <code>{f.path}</code>
              </li>
            ))}
          </ul>
          <DiffView diff={changes.diff} truncated={changes.truncated} note="커밋에는 전체가 들어갑니다." />
          {changes.secretsTotal > 0 && (
            <div className="secret-warning" role="alert">
              <b>시크릿으로 보이는 값이 {changes.secretsTotal}곳 있습니다</b>
              <p>
                에이전트가 쓴 파일은 쓸 때 검사하지만, 실행한 명령이 만든 파일은 여기서 처음 검사합니다. 커밋하면 저장소 기록에 남으니, 실제 비밀값이면 지우고 환경 변수로 옮기세요.
              </p>
              <ul>
                {changes.secrets.map((s) => (
                  <li key={`${s.path}:${s.line}`}>
                    <code>{s.path}:{s.line}</code> {SECRET_LABEL[s.kind] ?? s.kind}
                  </li>
                ))}
                {changes.secretsTotal > changes.secrets.length && <li>그 밖에 {changes.secretsTotal - changes.secrets.length}곳</li>}
              </ul>
              <label>
                <input
                  type="checkbox"
                  checked={secretsReviewed}
                  onChange={(e) => setReviewedTree(e.target.checked ? changes.tree : null)}
                  disabled={working || committing}
                />
                위 값을 확인했고, 실제 비밀값이 아니므로 커밋합니다
              </label>
            </div>
          )}
          {reviews.length > 0 && (
            <div className={`review-summary${openP1.length > 0 ? ' has-p1' : ''}`} role={openP1.length > 0 ? 'alert' : undefined}>
              <b>
                {openP1.length > 0
                  ? `리뷰의 P1 지적이 해결되지 않은 채 남았습니다 (${openP1.map((r) => `${r.stepId} ${r.blocking}건`).join(', ')})`
                  : `리뷰 게이트 ${reviews.length}개를 통과했습니다${followUps.length > 0 ? ` · 확인할 지적 ${followUps.length}건` : ''}`}
              </b>
              <p>리뷰는 에이전트의 판단입니다. 실행을 막을 수는 있지만 변경이 맞다는 근거는 아닙니다. 커밋 전에 직접 확인하세요.</p>
              {reviews.map((r) => r.findings.length > 0 && (
                <div key={r.stepId}>
                  <small>{r.stepId} · {r.round}번째 리뷰</small>
                  <FindingList findings={r.findings} />
                </div>
              ))}
              {followUps.length > 0 && (
                <button type="button" className="link" onClick={appendFollowUps} disabled={working || committing}>
                  P2~P5 지적을 커밋 메시지의 후속 항목으로 붙이기
                </button>
              )}
              {openP1.length > 0 && (
                <label>
                  <input
                    type="checkbox"
                    checked={p1Acknowledged}
                    onChange={(e) => setP1Tree(e.target.checked ? changes.tree : null)}
                    disabled={working || committing}
                  />
                  P1 지적을 확인했고, 이 상태로 커밋합니다
                </label>
              )}
            </div>
          )}
          <div className="commit-form">
            <textarea
              className="goal commit-message"
              value={message}
              onChange={(e) => setMessage(e.target.value)}
              placeholder={defaultMessage || '커밋 메시지'}
              aria-label="커밋 메시지"
              rows={message.includes('\n') ? 5 : 1}
              disabled={working || committing}
            />
            <button type="button"
              className="btn btn-primary"
              onClick={commit}
              disabled={working || committing || needsReview || needsP1 || !(message.trim() || defaultMessage)}
              title={
                working
                  ? '에이전트가 작업을 끝낸 뒤에 커밋할 수 있습니다.'
                  : needsReview
                    ? '시크릿으로 보이는 값을 확인한 뒤에 커밋할 수 있습니다.'
                    : needsP1
                      ? '해결되지 않은 P1 지적을 확인한 뒤에 커밋할 수 있습니다.'
                      : `원본 저장소의 ${repo.branch} 브랜치에 커밋합니다.`
              }
            >
              {committing ? '커밋하는 중…' : '브랜치에 커밋'}
            </button>
          </div>
        </>
      )}
    </div>
  );
}
