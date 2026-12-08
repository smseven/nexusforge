'use client';

import { useState } from 'react';

import type { RunEvent, Sop } from '@/lib/types';
import { useStickToBottom } from '@/lib/ui';

import { EventRow } from './Timeline';

const EXAMPLES = [
  'src/fizzbuzz.mjs 에 fizzbuzz(n) 함수를 만들고 테스트까지 작성해서 실행해줘',
  '이메일 주소 형식을 검사하는 validateEmail 함수를 테스트와 함께 만들어줘',
  '작업 폴더에 있는 파일을 읽고 무엇을 하는 코드인지 설명해줘',
];

/** 대화창에 활동 카드로 보여 줄 이벤트 */
const ACTIVITY = new Set([
  'tool.write',
  'tool.read',
  'tool.command',
  'skill.loaded',
  'memory.saved',
  'guardrail.blocked',
  'hook.result',
  'selfheal.retry',
  'circuit.open',
]);

export function Chat({
  sop,
  events,
  busy,
  engineName,
  blocked,
  onSend,
  onStop,
}: {
  sop: Sop;
  events: RunEvent[];
  busy: boolean;
  engineName: string;
  /** 보낼 수 없는 이유. 없으면 보낼 수 있다. */
  blocked: string | null;
  onSend: (text: string) => void;
  onStop: () => void;
}) {
  const [text, setText] = useState('');
  const roleName = (id: string) => sop.roles.find((r) => r.id === id)?.name ?? id;
  // 새 활동이 오면 맨 아래를 따라가되, 위로 올려 읽는 중이면 그대로 둔다.
  const scroll = useStickToBottom<HTMLDivElement>(`${events.length}:${busy}`);

  const send = (value: string) => {
    const trimmed = value.trim();
    if (!trimmed || busy || blocked) return;
    // 직접 보낸 지시는 항상 보이게 맨 아래로 간다.
    scroll.stick();
    onSend(trimmed);
    setText('');
  };

  const items = events.filter(
    (e) => e.type === 'chat.user' || e.type === 'agent.message' || e.type === 'turn.failed' || ACTIVITY.has(e.type),
  );

  return (
    <div className="chat">
      <div className="chat-thread" ref={scroll.ref} onScroll={scroll.onScroll}>
        {items.length === 0 && (
          <div className="chat-empty">
            <b>무엇을 만들까요?</b>
            <span>
              {engineName} 이(가) 격리된 작업 폴더에서 일합니다. 파일 쓰기와 명령 실행은 모두 하네스 검사를 통과해야 수행됩니다.
            </span>
            <div className="chat-examples">
              {EXAMPLES.map((ex) => (
                <button key={ex} onClick={() => send(ex)} disabled={busy || !!blocked}>
                  {ex}
                </button>
              ))}
            </div>
          </div>
        )}
        {items.map((e) => {
          if (e.type === 'chat.user') {
            return (
              <div key={e.seq} className="bubble bubble-user">
                {e.text}
              </div>
            );
          }
          if (e.type === 'agent.message') {
            return (
              <div key={e.seq} className="bubble bubble-agent">
                {e.text}
              </div>
            );
          }
          if (e.type === 'turn.failed') {
            return (
              <div key={e.seq} className="bubble bubble-error">
                <b>이번 지시를 끝내지 못했습니다</b>
                {e.reason}
              </div>
            );
          }
          return (
            <div key={e.seq} className="chat-activity">
              <EventRow e={e} roleName={roleName} />
            </div>
          );
        })}
        {busy && (
          <div className="bubble bubble-agent bubble-busy" aria-live="polite">
            <i />
            <i />
            <i />
            <span>{engineName} 작업 중</span>
          </div>
        )}
      </div>

      <form
        className="chat-input"
        onSubmit={(ev) => {
          ev.preventDefault();
          send(text);
        }}
      >
        <textarea
          value={text}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
              e.preventDefault();
              send(text);
            }
          }}
          placeholder={blocked ?? '지시를 입력하세요. Enter 로 보내고 Shift+Enter 로 줄을 바꿉니다.'}
          rows={3}
          disabled={!!blocked}
          aria-label="지시 입력"
        />
        {busy ? (
          <button type="button" className="btn" onClick={onStop}>
            중단
          </button>
        ) : (
          <button type="submit" className="btn btn-primary" disabled={!text.trim() || !!blocked}>
            보내기
          </button>
        )}
      </form>
    </div>
  );
}
