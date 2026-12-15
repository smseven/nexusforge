'use client';

/** SOP 실행에서 앱을 만드는 순서. 컨트롤마다 번호 뱃지로 붙여 무엇부터 하는지 보여 준다. */
export const SOP_FLOW: Record<number, { label: string; optional?: boolean }> = {
  1: { label: '절차(SOP) 고르기' },
  2: { label: 'AI 엔진 고르기 (시뮬레이션은 LLM 을 부르지 않음)' },
  3: { label: '무엇을 만들지 적기 · ✦ AI 나 프로젝트 설정으로 PRD 까지 채우기' },
  4: { label: '기존 저장소·참조 문서 연결', optional: true },
  5: { label: '하네스 정하기 (SOP 를 고르면 권장 하네스가 자동 적용)', optional: true },
  6: { label: '실행' },
  7: { label: '설계 승인 (역할 그래프의 승인자 노드)' },
  8: { label: '변경 확인 후 커밋 (저장소를 연결했을 때)', optional: true },
};

/** 순서 뱃지. 레이아웃을 밀지 않도록 폭이 없는 표식으로 넣고, 번호는 바로 뒤 컨트롤의 왼쪽 위 모서리에 겹쳐 그린다. */
export function FlowBadge({ n, inline = false }: { n: number; inline?: boolean }) {
  const step = SOP_FLOW[n];
  const text = `${n}단계${step.optional ? ' (선택)' : ''}: ${step.label}`;
  return (
    <i
      className={`flow-badge${inline ? ' is-inline' : ''}${step.optional ? ' is-optional' : ''}`}
      data-n={n}
      title={text}
      aria-hidden="true"
    />
  );
}
