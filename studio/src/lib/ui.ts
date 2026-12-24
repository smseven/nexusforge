import { useEffect, useRef } from 'react';

/**
 * 글을 클립보드에 복사한다. 됐으면 참. 브라우저가 막았거나(권한, 포커스) 클립보드를 쓸 수 없는 화면이면 거짓이다.
 * 실패를 삼키지 않고 돌려줘, 화면이 "복사했습니다"라고 잘못 말하지 않게 한다.
 */
export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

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

const FOCUSABLE = 'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

/**
 * 대화상자의 키보드 동작: Esc 로 닫기(`useEscape`), 열 때 대화상자로 포커스 옮기기,
 * Tab 이 대화상자 밖으로 나가지 않게 하기, 닫을 때 열기 전의 자리로 포커스 돌려주기.
 * 돌려주는 `ref` 를 `role="dialog"` 요소에 단다.
 */
export function useDialog<T extends HTMLElement>(onClose: () => void) {
  useEscape(onClose);
  const ref = useRef<T>(null);
  useEffect(() => {
    const el = ref.current;
    const before = document.activeElement as HTMLElement | null;
    if (el && !el.contains(document.activeElement)) {
      if (!el.hasAttribute('tabindex')) el.setAttribute('tabindex', '-1');
      el.focus({ preventScroll: true });
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Tab' || !el) return;
      const items = [...el.querySelectorAll<HTMLElement>(FOCUSABLE)].filter((n) => n.offsetParent !== null);
      if (items.length === 0) {
        e.preventDefault();
        return;
      }
      const first = items[0];
      const last = items[items.length - 1];
      const active = document.activeElement;
      if (e.shiftKey && (active === first || active === el)) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && active === last) {
        e.preventDefault();
        first.focus();
      }
    };
    el?.addEventListener('keydown', onKey);
    return () => {
      el?.removeEventListener('keydown', onKey);
      if (before?.isConnected) before.focus({ preventScroll: true });
    };
  }, []);
  return ref;
}

/**
 * 새 항목이 쌓이는 목록을 맨 아래에 붙여 둔다. 사용자가 위로 올려 읽는 중이면 끌어내리지 않는다.
 * 돌려주는 `ref` 는 스크롤되는 요소에, `onScroll` 은 그 요소의 스크롤 이벤트에 단다.
 * `stick()` 은 다음 변화에서 다시 맨 아래로 가게 한다(사용자가 직접 무언가를 보냈을 때).
 */
export function useStickToBottom<T extends HTMLElement>(change: unknown) {
  const ref = useRef<T>(null);
  const atBottom = useRef(true);
  // biome-ignore lint/correctness/useExhaustiveDependencies: change 는 내용이 바뀐 때를 알리는 값이다. 그때 맨 아래에 있었으면 따라 내려간다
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

/** 엔진이 적고 있는 행동의 종류를 화면에 보일 이름 */
const DRAFTING_KIND: Record<string, string> = {
  say: '말하기',
  read: '읽기',
  list: '폴더 보기',
  search: '검색',
  write: '쓰기',
  edit: '고치기',
  run: '실행',
  skill: '스킬 읽기',
  remember: '기억',
  attachment: '붙인 자료 읽기',
  reference: '참조 문서 읽기',
};

/**
 * 답을 받는 중에 엔진이 적고 있는 행동을 한 줄로: "쓰기 src/app.mjs (3번째 행동)".
 * 아직 실행한 것이 아니라 엔진이 답에 적고 있는 것이다. 모르는 종류는 적힌 그대로 보인다.
 */
export function draftingLabel(drafting: { actions: number; kind: string; target: string }): string {
  const kind = DRAFTING_KIND[drafting.kind] ?? drafting.kind;
  const target = drafting.target ? ` ${drafting.target}` : '';
  const order = drafting.actions > 1 ? ` (${drafting.actions}번째 행동)` : '';
  return `${kind}${target}${order}`;
}

/** 한 줄 글을 `max` 자 안에서 자른다. 단어 중간이 아니라 공백에서 끊고, 잘랐으면 말줄임표를 붙인다. */
export function clipLine(text: string, max: number): string {
  const line = text.split(/\r?\n/)[0].trim();
  if (line.length <= max) return line;
  const cut = line.slice(0, max - 1);
  const space = cut.lastIndexOf(' ');
  return `${(space > max * 0.6 ? cut.slice(0, space) : cut).trimEnd()}…`;
}
