import { useEffect, useRef } from 'react';

/** 열려 있는 대화상자의 닫기 동작. 나중에 열린 것이 뒤에 온다. */
const escapeStack: { current: () => void }[] = [];

function onEscapeKey(e: KeyboardEvent) {
  if (e.key !== 'Escape' || e.isComposing) return;
  // 대화상자 위에 대화상자가 열려 있으면 맨 위의 것만 닫는다.
  escapeStack[escapeStack.length - 1]?.current();
}

/** Esc 를 누르면 `onClose` 를 부른다. 대화상자에서 쓴다. 겹쳐 열려 있으면 맨 위의 것만 닫힌다. */
export function useEscape(onClose: () => void) {
  const latest = useRef(onClose);
  latest.current = onClose;
  useEffect(() => {
    if (escapeStack.length === 0) window.addEventListener('keydown', onEscapeKey);
    escapeStack.push(latest);
    return () => {
      escapeStack.splice(escapeStack.indexOf(latest), 1);
      if (escapeStack.length === 0) window.removeEventListener('keydown', onEscapeKey);
    };
  }, []);
}

/**
 * 새 항목이 쌓이는 목록을 맨 아래에 붙여 둔다. 사용자가 위로 올려 읽는 중이면 끌어내리지 않는다.
 * 돌려주는 `ref` 는 스크롤되는 요소에, `onScroll` 은 그 요소의 스크롤 이벤트에 단다.
 * `stick()` 은 다음 변화에서 다시 맨 아래로 가게 한다(사용자가 직접 무언가를 보냈을 때).
 */
export function useStickToBottom<T extends HTMLElement>(change: unknown) {
  const ref = useRef<T>(null);
  const atBottom = useRef(true);
  useEffect(() => {
    const el = ref.current;
    if (el && atBottom.current) el.scrollTop = el.scrollHeight;
  }, [change]);
  const onScroll = () => {
    const el = ref.current;
    if (el) atBottom.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
  };
  const stick = () => {
    atBottom.current = true;
  };
  return { ref, onScroll, stick };
}

/** 한 줄 글을 `max` 자 안에서 자른다. 단어 중간이 아니라 공백에서 끊고, 잘랐으면 말줄임표를 붙인다. */
export function clipLine(text: string, max: number): string {
  const line = text.split(/\r?\n/)[0].trim();
  if (line.length <= max) return line;
  const cut = line.slice(0, max - 1);
  const space = cut.lastIndexOf(' ');
  return `${(space > max * 0.6 ? cut.slice(0, space) : cut).trimEnd()}…`;
}
