import { useEffect, useRef, useState } from 'react';

import type { RunEvent } from './types';

const BASE_TITLE = 'NexusForge Studio';
const PREF_KEY = 'nexusforge.notify';

/** 브라우저 알림을 켜 두었는지. 권한과 별개로 사용자가 끌 수 있다. */
export function loadNotifyPref(): boolean {
  try {
    return localStorage.getItem(PREF_KEY) === '1';
  } catch {
    return false;
  }
}

export function saveNotifyPref(on: boolean) {
  try {
    if (on) localStorage.setItem(PREF_KEY, '1');
    else localStorage.removeItem(PREF_KEY);
  } catch {
    // 저장하지 못해도 이번 화면에서는 켜진다.
  }
}

/** 사람이 봐야 할 일인지. 대화는 지시가 끝났을 때, SOP 는 승인 대기와 끝났을 때다. */
function noticeOf(e: RunEvent, chat: boolean): { badge: string; title: string } | null {
  switch (e.type) {
    case 'approval.requested':
      return { badge: '승인 대기', title: '승인이 필요합니다' };
    case 'run.completed':
      return { badge: '완료', title: 'SOP 실행을 마쳤습니다' };
    case 'run.failed':
      return { badge: '실패', title: 'SOP 실행이 실패했습니다' };
    case 'turn.failed':
      return { badge: '실패', title: '지시를 끝내지 못했습니다' };
    case 'step.completed':
      return chat ? { badge: '답변', title: '에이전트가 답했습니다' } : null;
    default:
      return null;
  }
}

const looking = () => typeof document !== 'undefined' && document.visibilityState === 'visible' && document.hasFocus();

/**
 * 다른 창을 보고 있을 때 승인 대기·완료·실패를 알린다: 탭 제목 앞에 `[승인 대기]` 같은 표시를 붙이고,
 * 켜 두었으면 브라우저 알림을 띄운다. 화면으로 돌아오면 표시를 지운다. 승인을 기다리는 동안에는 늘 표시한다.
 * 데스크톱 앱은 서버가 OS 알림을 띄우므로 브라우저 알림은 띄우지 않는다.
 */
export function useAttention(streams: { chat: boolean; events: RunEvent[]; subject: string }[], waiting: boolean, notify: boolean) {
  const [badge, setBadge] = useState<string | null>(null);
  // 화면을 연 시각. 다시 불러온 지난 기록으로는 알리지 않는다.
  const opened = useRef(Date.now());
  const seen = useRef(new Map<string, number>());

  useEffect(() => {
    for (const { chat, events, subject } of streams) {
      const key = events[0]?.runId;
      if (!key) continue;
      const last = seen.current.get(key) ?? 0;
      let failed = false;
      for (const e of events) {
        if (e.seq <= last) continue;
        const after = failed;
        failed = e.type === 'turn.failed';
        if (e.ts < opened.current || looking()) continue;
        // 실패한 지시에는 끝 표시가 이어서 온다. 한 번만 알린다.
        if (after && e.type === 'step.completed') continue;
        const notice = noticeOf(e, chat);
        if (!notice) continue;
        setBadge(notice.badge);
        if (notify && 'Notification' in window && Notification.permission === 'granted') {
          const n = new Notification(notice.title, { body: subject, tag: `nexusforge-${key}` });
          n.onclick = () => {
            window.focus();
            n.close();
          };
        }
      }
      if (events.length > 0) seen.current.set(key, events[events.length - 1].seq);
    }
  }, [streams, notify]);

  useEffect(() => {
    const back = () => looking() && setBadge(null);
    window.addEventListener('focus', back);
    document.addEventListener('visibilitychange', back);
    return () => {
      window.removeEventListener('focus', back);
      document.removeEventListener('visibilitychange', back);
    };
  }, []);

  useEffect(() => {
    const shown = badge ?? (waiting ? '승인 대기' : null);
    document.title = shown ? `[${shown}] ${BASE_TITLE}` : BASE_TITLE;
  }, [badge, waiting]);
}
