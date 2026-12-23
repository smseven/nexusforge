import { describe, expect, it } from 'vitest';

import { assembleBrief, emptyBrief } from './ProjectBrief';

describe('assembleBrief', () => {
  it('첫 줄은 한 줄 요약이고, 채운 칸만 정해진 순서와 제목으로 잇는다', () => {
    const brief = emptyBrief();
    brief.summary = '  주문 관리 서비스  ';
    brief.fields.convention = '함수는 동사로 시작한다';
    brief.fields.prd = '주문을 만들고 취소한다\n';
    expect(assembleBrief(brief)).toBe('주문 관리 서비스\n\n## PRD\n주문을 만들고 취소한다\n\n## Coding convention\n함수는 동사로 시작한다');
  });

  it('비어 있으면 빈 글이다', () => {
    expect(assembleBrief(emptyBrief())).toBe('');
  });
});
