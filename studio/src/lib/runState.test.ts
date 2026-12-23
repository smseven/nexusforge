import { describe, expect, it } from 'vitest';

import { chatPart, deriveRun, effectiveEvents } from './runState';
import type { RunEvent, RunEventBody, Sop } from './types';

/** 번호를 차례로 붙인 이벤트 목록 */
function log(...bodies: RunEventBody[]): RunEvent[] {
  return bodies.map((body, i) => ({ ...body, seq: i + 1, ts: 1000 + i, runId: 'r' }) as RunEvent);
}

const sop: Sop = {
  id: 'layers',
  name: 'Layers',
  description: '',
  roles: [
    { id: 'builder', name: 'Builder', title: '구현', kind: 'agent' },
    { id: 'reviewer', name: 'Reviewer', title: '리뷰', kind: 'agent', access: 'read' },
    { id: 'tester', name: 'Tester', title: '테스트 리뷰', kind: 'agent' },
  ],
  steps: [
    { id: 'build', role: 'builder', title: '구현', skills: [], handoff: [] },
    { id: 'review', role: 'reviewer', title: '코드 리뷰', skills: [], handoff: [], gate: 'review', rework: 'build' },
    { id: 'test-review', role: 'tester', title: '테스트 리뷰', skills: [], handoff: [], gate: 'review', rework: 'build' },
  ],
};

const started: RunEventBody = { type: 'run.started', sopId: 'layers', goal: 'g', provider: 'simulated', harness: 'project' };
const start = (stepId: string, role: string): RunEventBody => ({ type: 'step.started', stepId, role, title: stepId });
const done = (stepId: string, role: string): RunEventBody => ({ type: 'step.completed', stepId, role });
const checked = (stepId: string, role: string, blocking: number, round: number): RunEventBody => ({
  type: 'review.checked',
  stepId,
  role,
  findings: [],
  blocking,
  round,
  maxRounds: 2,
});

describe('effectiveEvents', () => {
  it('되돌리지 않았으면 그대로다', () => {
    const events = log(started, start('build', 'builder'), done('build', 'builder'));
    expect(effectiveEvents(events)).toBe(events);
  });

  it('체크포인트 뒤의 기록을 빼되, 그 단계의 완료까지는 체크포인트의 상태로 본다', () => {
    const events = log(
      started,
      start('build', 'builder'),
      { type: 'checkpoint.saved', stepId: 'build', role: 'builder', hash: 'h1', files: 1 },
      done('build', 'builder'),
      start('review', 'reviewer'),
      checked('review', 'reviewer', 1, 1),
      { type: 'checkpoint.restored', stepId: 'build', role: 'builder', hash: 'h1', files: 1, toSeq: 3 },
    );
    expect(effectiveEvents(events).map((e) => e.seq)).toEqual([1, 2, 3, 4, 7]);
  });

  it('"되돌리기 전" 체크포인트로 되돌리면 그 체크포인트까지만 남긴다', () => {
    const events = log(
      started,
      start('build', 'builder'),
      { type: 'checkpoint.saved', stepId: 'build', role: 'builder', hash: 'h1', files: 1, safety: true },
      done('build', 'builder'),
      { type: 'checkpoint.restored', stepId: 'build', role: 'builder', hash: 'h1', files: 1, toSeq: 3 },
    );
    expect(effectiveEvents(events).map((e) => e.seq)).toEqual([1, 2, 3, 5]);
  });

  it('가리키는 체크포인트가 기록에 없으면 아무것도 빼지 않는다', () => {
    const events = log(started, { type: 'checkpoint.restored', stepId: 'build', role: 'builder', hash: 'h', files: 0, toSeq: 99 });
    expect(effectiveEvents(events)).toBe(events);
  });
});

describe('chatPart', () => {
  it('대화로 이어 간 뒤의 기록만 남기고 저장소 연결은 앞에서 가져온다', () => {
    const events = log(
      { type: 'repo.attached', source: '/repo', base: 'b', branch: 'nexus/1', dirty: 0 },
      started,
      start('build', 'builder'),
      { type: 'chat.continued', sopId: 'layers', engine: 'claude' },
      start('t1', 'agent'),
    );
    expect(chatPart(events).map((e) => e.seq)).toEqual([1, 5]);
  });
});

describe('deriveRun', () => {
  it('재개하면 다시 할 단계와 그 뒤가 대기로 돌아가고, 역할 표시는 정해진 값(neutral)을 쓴다', () => {
    const view = deriveRun(
      sop,
      log(
        started,
        start('build', 'builder'),
        done('build', 'builder'),
        start('review', 'reviewer'),
        checked('review', 'reviewer', 1, 3),
        { type: 'run.failed', reason: 'P1 이 남았습니다' },
        { type: 'run.resumed', stepId: 'build', role: 'builder' },
      ),
    );
    expect(view.status).toBe('running');
    expect(view.failReason).toBeNull();
    expect(view.steps).toEqual({ build: 'pending', review: 'pending', 'test-review': 'pending' });
    for (const role of Object.values(view.roles)) {
      expect(['neutral', 'ok', 'bad', 'warn']).toContain(role.tone);
      expect(role.status).toBe('idle');
    }
  });

  it('리뷰의 P1 은 그 단계를 실패로, 재작업은 되돌아간 단계부터 대기로 보인다', () => {
    const before = log(started, start('build', 'builder'), done('build', 'builder'), start('review', 'reviewer'), checked('review', 'reviewer', 2, 1));
    const blocked = deriveRun(sop, before);
    expect(blocked.steps.review).toBe('failed');
    expect(blocked.reviews).toMatchObject([{ stepId: 'review', blocking: 2, round: 1 }]);

    // 병렬 묶음에서 함께 요청한 게이트마다 재작업 기록이 온다.
    const after = deriveRun(
      sop,
      log(
        ...(before as RunEventBody[]),
        { type: 'rework.started', stepId: 'build', role: 'builder', from: 'review', round: 1 },
        { type: 'rework.started', stepId: 'build', role: 'builder', from: 'test-review', round: 1 },
      ),
    );
    expect(after.steps).toEqual({ build: 'pending', review: 'pending', 'test-review': 'pending' });
    expect(after.roles.builder.tone).toBe('warn');
  });

  it('체크포인트로 되돌린 뒤의 상태는 되돌린 구간을 뺀 기록으로 계산한다', () => {
    const view = deriveRun(
      sop,
      log(
        started,
        start('build', 'builder'),
        { type: 'checkpoint.saved', stepId: 'build', role: 'builder', hash: 'h1', files: 1 },
        done('build', 'builder'),
        start('review', 'reviewer'),
        checked('review', 'reviewer', 1, 1),
        { type: 'checkpoint.restored', stepId: 'build', role: 'builder', hash: 'h1', files: 1, toSeq: 3 },
      ),
    );
    expect(view.steps.build).toBe('done');
    expect(view.steps.review).toBe('pending');
    expect(view.reviews).toEqual([]);
  });
});
