'use client';

import { useEffect, useState } from 'react';

import { api } from '@/lib/api';
import type { ApprovalReview } from '@/lib/types';

import { DiffView } from './Changes';

/**
 * 승인 요청 카드. 검토할 산출물을 바로 열 수 있고, 앞서 반려한 승인이면 그 뒤로 무엇이 바뀌었는지 보여 준다.
 * `onOpen` 은 산출물 탭에서 파일을 연다.
 */
export function ApprovalCard({
  runId,
  approval,
  reason,
  onReason,
  onApprove,
  onOpen,
  onReview,
}: {
  runId: string;
  approval: { stepId: string; summary: string };
  reason: string;
  onReason: (text: string) => void;
  onApprove: (approved: boolean) => void;
  onOpen: (path: string) => void;
  onReview?: () => void;
}) {
  const [review, setReview] = useState<ApprovalReview | null>(null);
  const [showDiff, setShowDiff] = useState(true);

  // biome-ignore lint/correctness/useExhaustiveDependencies: 승인 요청(단계)이 바뀔 때마다 검토 자료를 다시 읽으려고 approval.stepId 를 넣었다
  useEffect(() => {
    let stale = false;
    setReview(null);
    api
      .review(runId)
      .then((r) => !stale && setReview(r.review))
      .catch(() => {});
    return () => {
      stale = true;
    };
  }, [runId, approval.stepId]);

  const named = review?.files.filter((f) => f.named) ?? [];
  const written = review?.files.filter((f) => !f.named) ?? [];
  const rework = review?.rework;

  return (
    <div className="approval">
      <b>승인이 필요합니다</b>
      <span>{approval.summary}</span>
      {onReview && <button type="button" className="btn" onClick={onReview}>시안 보기</button>}
      {review && review.files.length > 0 && (
        <section className="approval-files" aria-label="검토할 산출물">
          {[...named, ...written].map((f) => (
            <button type="button" key={f.path} className={`file-chip${f.named ? ' is-named' : ''}`} onClick={() => onOpen(f.path)} title={f.named ? '승인 단계가 검토하라고 한 파일입니다. 눌러서 엽니다.' : '앞선 승인 뒤에 에이전트가 쓴 파일입니다. 눌러서 엽니다.'}>
              <span>{f.path}</span>
            </button>
          ))}
        </section>
      )}
      {rework && (
        <div className="approval-rework">
          <button type="button" className="link" onClick={() => setShowDiff((v) => !v)} aria-expanded={showDiff}>
            {showDiff ? '▾' : '▸'} 반려한 뒤 바뀐 내용
          </button>
          {rework.reason && <small>반려 사유: {rework.reason}</small>}
          {showDiff &&
            (rework.diff.trim() ? (
              <DiffView diff={rework.diff} truncated={rework.truncated} />
            ) : (
              <small>반려한 뒤로 바뀐 파일이 없습니다.</small>
            ))}
        </div>
      )}
      <textarea
        className="approval-reason"
        value={reason}
        onChange={(e) => onReason(e.target.value)}
        maxLength={2000}
        rows={2}
        placeholder="반려 사유 (선택) · 재개하면 앞 단계를 이 사유대로 다시 합니다"
        aria-label="반려 사유"
      />
      <div>
        <button type="button" className="btn btn-primary" onClick={() => onApprove(true)}>
          승인
        </button>
        <button type="button" className="btn" onClick={() => onApprove(false)}>
          반려
        </button>
      </div>
    </div>
  );
}
