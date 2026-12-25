'use client';

import { useEffect, useState } from 'react';

import type { RunView } from '@/lib/runState';
import type { CallProgress } from '@/lib/types';
import { draftingLabel } from '@/lib/ui';

const bytesLabel = (n: number) => (n >= 1_048_576 ? `${(n / 1_048_576).toFixed(1)}MB` : n >= 1024 ? `${(n / 1024).toFixed(1)}KB` : `${n}B`);

/**
 * 이 실행이 부르는 엔진과 그 엔진 CLI 가 실제로 쓴 모델. 모델은 엔진의 답에 적혀 온 것만 보여 주고 짐작하지 않는다.
 */
export function EngineBadge({ engine }: { engine: NonNullable<RunView['engine']> }) {
  const model = engine.model ?? '모델 미확인';
  return (
    <span
      className={`badge-engine${engine.active ? ' active' : ''}`}
      title={
        engine.model
          ? `${engine.active ? '지금 답을 기다리는' : '마지막으로 답한'} 엔진입니다. 모델은 엔진 CLI 가 답과 함께 알려 준 값입니다(모델을 고르지 않았으면 CLI 의 기본 모델).`
          : '엔진 CLI 가 아직 쓴 모델을 알려 주지 않았습니다. 첫 답이 오면 표시합니다.'
      }
    >
      {engine.active ? '작동 중' : '엔진'} · {engine.name} · <code>{model}</code>
    </span>
  );
}

/**
 * 답을 기다리는 엔진 호출: 몇 번째 왕복인지, 얼마나 기다렸는지, 지금까지 받은 양.
 * 받은 양은 엔진이 흘려보내는 진행 출력(stream-json)이 있을 때만 늘어난다.
 * 그런 엔진이면 지금 답에 적고 있는 행동(종류와 대상)도 보여 준다. 적고 있는 것이지 실행한 것이 아니다.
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
  const mine = progress && progress.stepId === call.stepId && progress.iteration === call.iteration ? progress : null;
  const bytes = mine?.bytes ?? 0;
  const drafting = mine?.drafting ? draftingLabel(mine.drafting) : null;
  return (
    <span
      className="call-status"
      role="status"
      title={`${call.engine} 의 답을 기다리는 중입니다. 한 번의 지시(SOP 는 단계)에서 엔진과 최대 ${call.maxIterations}번 주고받습니다.`}
    >
      <i aria-hidden />
      {call.iteration}/{call.maxIterations}회차 · {Math.floor(seconds / 60)}:{String(seconds % 60).padStart(2, '0')}
      {bytes > 0 ? ` · ${bytesLabel(bytes)} 수신` : ' · 응답 대기'}
      {drafting && <span className="call-drafting" title="엔진이 지금 답에 적고 있는 행동입니다. 답이 다 온 뒤에 하네스가 검사하고 실행합니다."> · 적는 중: {drafting}</span>}
    </span>
  );
}
