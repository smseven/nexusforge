'use client';

import { useEffect, useState } from 'react';

import type { RunView } from '@/lib/runState';
import type { CallProgress } from '@/lib/types';

const bytesLabel = (n: number) => (n >= 1_048_576 ? `${(n / 1_048_576).toFixed(1)}MB` : n >= 1024 ? `${(n / 1024).toFixed(1)}KB` : `${n}B`);

/**
 * 답을 기다리는 엔진 호출: 몇 번째 왕복인지, 얼마나 기다렸는지, 지금까지 받은 양.
 * 받은 양은 엔진이 흘려보내는 진행 출력(stream-json)이 있을 때만 늘어난다.
 */
export function CallStatus({ call, progress }: { call: RunView['call']; progress: CallProgress | null }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!call) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [call]);
  if (!call) return null;
  const seconds = Math.max(0, Math.floor((now - call.ts) / 1000));
  const bytes = progress && progress.stepId === call.stepId && progress.iteration === call.iteration ? progress.bytes : 0;
  return (
    <span
      className="call-status"
      role="status"
      title={`${call.engine} 의 답을 기다리는 중입니다. 한 번의 지시(SOP 는 단계)에서 엔진과 최대 ${call.maxIterations}번 주고받습니다.`}
    >
      <i aria-hidden />
      {call.iteration}/{call.maxIterations}회차 · {Math.floor(seconds / 60)}:{String(seconds % 60).padStart(2, '0')}
      {bytes > 0 ? ` · ${bytesLabel(bytes)} 수신` : ' · 응답 대기'}
    </span>
  );
}
