'use client';

import { useEffect, useState } from 'react';
import type { RunEvent } from '@/lib/types';

/** 대화에서는 지시 사이의 대기 시간을 제외하고 실제 턴 시간을 합산한다. */
export function elapsedTime(events: RunEvent[], interactive: boolean, now: number): { ms: number; active: boolean } {
  let started: number | null = null;
  let ms = 0;
  for (const event of events) {
    const begins = interactive ? event.type === 'step.started' : event.type === 'run.started' || event.type === 'run.resumed';
    const ends = event.type === 'run.completed' || event.type === 'run.failed' || event.type === 'run.stopped'
      || (interactive && event.type === 'step.completed');
    if (begins && started === null) started = event.ts;
    if (ends && started !== null) {
      ms += Math.max(0, event.ts - started);
      started = null;
    }
  }
  return { ms: ms + (started === null ? 0 : Math.max(0, now - started)), active: started !== null };
}

/** `frozen` 이면(지난 실행을 읽기 전용으로 연 경우) 끝나지 않은 구간도 마지막 기록 시각까지만 센다. */
export function ElapsedTime({ events, interactive, frozen = false }: { events: RunEvent[]; interactive: boolean; frozen?: boolean }) {
  const [now, setNow] = useState(() => Date.now());
  const lastTs = events.length > 0 ? events[events.length - 1].ts : 0;
  const measured = elapsedTime(events, interactive, frozen ? lastTs : now);
  const ms = measured.ms;
  const active = measured.active && !frozen;
  useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [active]);
  const seconds = Math.floor(ms / 1000);
  const text = [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, seconds % 60]
    .map((value) => String(value).padStart(2, '0')).join(':');
  return <span className="elapsed-time" role="timer" aria-label={`개발 경과 시간 ${text}`}
    title={interactive ? '지시별 작업 시간의 합계입니다. 지시 사이 대기 시간은 제외합니다.' : '실행 시간의 합계입니다. 사람 승인 대기를 포함하고, 멈춰 있던 시간은 제외합니다.'}>
    {interactive ? '누적 작업' : '실행 경과'} <b>{text}</b>
  </span>;
}
