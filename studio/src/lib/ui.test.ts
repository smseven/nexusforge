import { afterEach, describe, expect, it, vi } from 'vitest';

import { clipLine, copyText, draftingLabel } from './ui';

describe('clipLine', () => {
  it('첫 줄만 쓰고 짧으면 그대로 둔다', () => {
    expect(clipLine('  첫 줄  \n둘째 줄', 20)).toBe('첫 줄');
  });

  it('길면 공백에서 끊고 말줄임표를 붙인다', () => {
    const clipped = clipLine('alpha beta gamma delta epsilon', 20);
    expect(clipped).toBe('alpha beta gamma…');
    expect(clipped.length).toBeLessThanOrEqual(20);
  });

  it('끊을 공백이 너무 앞이면 글자 수로 자른다', () => {
    expect(clipLine('a bcdefghijklmnopqrstuvwxyz', 10)).toBe('a bcdefgh…');
  });
});

describe('copyText', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('복사했으면 참', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    expect(await copyText('hello')).toBe(true);
    expect(writeText).toHaveBeenCalledWith('hello');
  });

  it('브라우저가 막았거나 클립보드가 없으면 거짓이고 던지지 않는다', async () => {
    vi.stubGlobal('navigator', { clipboard: { writeText: vi.fn().mockRejectedValue(new Error('denied')) } });
    expect(await copyText('hello')).toBe(false);
    vi.stubGlobal('navigator', {});
    expect(await copyText('hello')).toBe(false);
  });
});

describe('draftingLabel', () => {
  it('종류를 화면의 이름으로 바꾸고 대상을 붙인다', () => {
    expect(draftingLabel({ actions: 1, kind: 'write', target: 'src/app.mjs' })).toBe('쓰기 src/app.mjs');
    expect(draftingLabel({ actions: 3, kind: 'run', target: 'node --test' })).toBe('실행 node --test (3번째 행동)');
  });

  it('대상이 없으면 종류만, 모르는 종류는 적힌 그대로 보인다', () => {
    expect(draftingLabel({ actions: 1, kind: 'say', target: '' })).toBe('말하기');
    expect(draftingLabel({ actions: 2, kind: 'finding', target: '' })).toBe('finding (2번째 행동)');
  });
});
