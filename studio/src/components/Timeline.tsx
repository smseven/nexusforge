'use client';

import type { Finding, RunEvent, Sop } from '@/lib/types';
import { useStickToBottom } from '@/lib/ui';

import { useState } from 'react';

import { ERROR_LABEL } from './EngineManager';
import { DEMOTE_REASON, SKIP_REASON } from './ReferenceField';

const RULE_LABEL: Record<string, string> = {
  blocked_command: '차단 명령',
  shell_operator: '셸 연산자',
  not_allowlisted: '허용 목록 밖',
  path_escape: '작업공간 이탈',
  protected_path: '보호 경로',
  secret_detected: '시크릿 감지',
  empty_command: '빈 명령',
  read_only_role: '읽기 전용 역할',
};

const PRIORITY_TONE: Record<string, string> = { P1: 'bad', P2: 'warn', P3: 'dim', P4: 'dim', P5: 'dim' };

/** 리뷰 지적 목록. Changes 탭에서도 쓴다. */
export function FindingList({ findings }: { findings: Finding[] }) {
  return (
    <ul className="finding-list">
      {findings.map((f, i) => (
        <li key={i} className={`finding fd-${PRIORITY_TONE[f.priority] ?? 'dim'}`}>
          <span className={`prio prio-${f.priority}`}>{f.priority}</span>
          {f.path && (
            <code>
              {f.path}
              {f.line ? `:${f.line}` : ''}
            </code>
          )}{' '}
          {f.message}
          {f.rule && <small> [{f.rule}]</small>}
        </li>
      ))}
    </ul>
  );
}

function Row({ tone, tag, children }: { tone: string; tag: string; children: React.ReactNode }) {
  return (
    <div className={`tl-row tl-${tone}`}>
      <span className="tl-tag">{tag}</span>
      <div className="tl-body">{children}</div>
    </div>
  );
}

/** 체크포인트 되돌리기. 한 번 더 눌러 확인받는다. */
function RestoreButton({ onRestore, disabled }: { onRestore: () => Promise<void>; disabled: boolean }) {
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  if (!asking) {
    return (
      <button type="button" className="link" onClick={() => setAsking(true)} disabled={disabled} title={disabled ? '에이전트가 작업 중일 때는 되돌릴 수 없습니다.' : '작업 폴더를 이 시점의 상태로 되돌립니다.'}>
        이 시점으로 되돌리기
      </button>
    );
  }
  return (
    <span className="restore-ask" role="alertdialog" aria-label="체크포인트 되돌리기">
      그 뒤의 파일 변경이 사라집니다. 지금 상태는 따로 남겨 다시 되돌릴 수 있습니다.
      <button type="button"
        className="btn btn-danger"
        disabled={busy}
        onClick={() => {
          setBusy(true);
          void onRestore().finally(() => {
            setBusy(false);
            setAsking(false);
          });
        }}
      >
        {busy ? '되돌리는 중…' : '되돌리기'}
      </button>
      <button type="button" className="btn btn-ghost" onClick={() => setAsking(false)} disabled={busy}>
        취소
      </button>
    </span>
  );
}

/** 체크포인트를 되돌릴 수 있게 하는 것: 작업 중인지와 되돌리는 동작 */
export interface Restorer {
  busy: boolean;
  restore: (seq: number) => Promise<void>;
}

export function EventRow({ e, roleName, restorer }: { e: RunEvent; roleName: (id: string) => string; restorer?: Restorer }) {
  switch (e.type) {
    case 'run.started':
      return (
        <Row tone="info" tag="시작">
          <b>{e.goal.split(/\r?\n/)[0]}</b>
          {e.attachments && e.attachments.length > 0 && (
            <small>
              붙인 자료 {e.attachments.length}개: {e.attachments.map((a) => a.name).join(', ')}
            </small>
          )}
          {/* 프로젝트 브리프처럼 여러 줄인 목표는 첫 줄만 보이고, 나머지는 펼쳐서 본다. */}
          {/\n/.test(e.goal.trim()) && (
            <details>
              <summary>브리프 전체 보기</summary>
              <pre>{e.goal}</pre>
            </details>
          )}
          <small>
            에이전트: {e.provider === 'simulated' ? '시뮬레이션(대본)' : e.provider} · 하네스:{' '}
            {e.harness === 'project' ? '프로젝트 harness.toml' : '생성기 결과'}
          </small>
        </Row>
      );
    case 'skill.loaded':
      return (
        <Row tone="skill" tag="스킬">
          <code>{e.skill}</code> 로드 <small>약 {e.tokens} 토큰</small>
        </Row>
      );
    case 'agent.message':
      return (
        <Row tone="plain" tag="발화">
          {e.text}
        </Row>
      );
    case 'tool.write':
      return (
        <Row tone="plain" tag="쓰기">
          <code>{e.path}</code> <small>{e.bytes} B</small>
        </Row>
      );
    case 'tool.command':
      return (
        <Row tone={e.exitCode === 0 ? 'ok' : 'bad'} tag="실행">
          <code>$ {e.command}</code> <small>종료 코드 {e.exitCode ?? '없음'}</small>
          {e.output && (
            <details>
              <summary>출력 보기</summary>
              <pre>{e.output}</pre>
            </details>
          )}
        </Row>
      );
    case 'guardrail.blocked':
      return (
        <Row tone="bad" tag="차단">
          <b>{RULE_LABEL[e.rule] ?? e.rule}</b> <code>{e.target}</code>
          <small>{e.detail}</small>
        </Row>
      );
    case 'hook.result':
      return (
        <Row tone={e.result.passed ? 'ok' : 'bad'} tag="검증">
          <b>{e.result.passed ? '통과' : '실패'}</b>{' '}
          <small>
            {e.phase === 'pre_exit' ? '최종 검증' : '수정 후 검증'} · {e.result.duration_ms}ms
            {e.result.checkpoint_hash && ` · ${e.result.checkpoint_hash}`}
          </small>
          {e.result.commands.map((c, i) => (
            <code key={i} className="tl-cmd">
              {c.exit_code === 0 ? '✓' : '✗'} {c.command}
            </code>
          ))}
          {e.result.diagnostics.map((d, i) => (
            <span key={i} className="tl-diag">
              {d.file_path ? `${d.file_path}:${d.line}` : '출력'} — {d.message}
            </span>
          ))}
        </Row>
      );
    case 'selfheal.retry':
      return (
        <Row tone="warn" tag="자가 수정">
          진단을 받아 다시 시도합니다 <small>{e.attempt}/{e.max}회째</small>
        </Row>
      );
    case 'circuit.open':
      return (
        <Row tone="bad" tag="서킷">
          {e.attempts}회 연속 실패로 서킷 브레이커가 열렸습니다
        </Row>
      );
    case 'handoff':
      return (
        <Row tone={e.kind === 'feedback' ? 'warn' : 'flow'} tag="전달">
          {roleName(e.from)} → {roleName(e.to)} <small>{e.artifact}</small>
        </Row>
      );
    case 'approval.requested':
      return (
        <Row tone="warn" tag="승인 요청">
          {e.summary}
        </Row>
      );
    case 'approval.resolved':
      return (
        <Row tone={e.approved ? 'ok' : 'bad'} tag="승인">
          {e.approved ? '승인했습니다' : e.reason ? `반려했습니다 · 사유: ${e.reason}` : '반려했습니다'}
        </Row>
      );
    case 'checkpoint.saved':
      return (
        <Row tone="dim" tag={e.safety ? '되돌리기 전' : '체크포인트'}>
          <code>{e.hash}</code> <small>파일 {e.files}개{e.safety ? ' · 되돌리기 직전의 상태' : ''}</small>
          {restorer && e.snapshot && <RestoreButton disabled={restorer.busy} onRestore={() => restorer.restore(e.seq)} />}
        </Row>
      );
    case 'checkpoint.restored':
      return (
        <Row tone="warn" tag="되돌림">
          <b>작업 폴더를 체크포인트 {e.hash} 로 되돌렸습니다</b>
          <small>{e.stepId} 시점 · 파일 {e.files}개. 이 뒤의 파일 변경은 사라졌습니다.</small>
        </Row>
      );
    case 'chat.continued':
      return (
        <Row tone="info" tag="대화로">
          <b>SOP 실행을 마치고 같은 작업 폴더에서 대화로 이어 갑니다</b>
        </Row>
      );
    case 'requirements.checked': {
      const label = { verified: '통과 확인', covered: '테스트 있음', failed: '실패', untested: '테스트 없음' } as const;
      const good = (status: keyof typeof label) => status === 'verified' || status === 'covered';
      const lacking = e.items.filter((item) => !good(item.status)).length;
      return (
        <Row tone={lacking === 0 ? 'ok' : e.required ? 'bad' : 'warn'} tag="요구사항">
          <b>
            {e.items.length}개 가운데 {e.items.length - lacking}개에 테스트가 있습니다
          </b>{' '}
          <small>{e.required ? '완료 조건에 포함' : '참고용(완료 조건에 넣으려면 exit_criteria.require_requirements)'}</small>
          {e.items.map((item) => (
            <span key={item.id} className={`tl-check ${good(item.status) ? 'ok' : 'bad'}`} title={item.tests.join(', ')}>
              {good(item.status) ? '✓' : '✗'} <code>{item.id}</code> {label[item.status]} <small>{item.text}</small>
            </span>
          ))}
        </Row>
      );
    }
    case 'exit.checked':
      return (
        <Row tone={e.met ? 'ok' : 'bad'} tag="완료 조건">
          <b>{e.met ? '충족' : '미충족'}</b>
          {e.items.map((item, i) => (
            <span key={i} className={`tl-check ${item.ok ? 'ok' : 'bad'}`}>
              {item.ok ? '✓' : '✗'} {item.label} <small>{item.detail}</small>
            </span>
          ))}
        </Row>
      );
    case 'chat.user':
      return (
        <Row tone="info" tag="지시">
          {e.text}
          {e.attachments && e.attachments.length > 0 && (
            <small>
              붙인 자료 {e.attachments.length}개: {e.attachments.map((a) => a.name).join(', ')}
            </small>
          )}
        </Row>
      );
    case 'tool.read':
      return (
        <Row tone="plain" tag="읽기">
          <code>{e.path}</code> <small>{e.bytes} B</small>
        </Row>
      );
    case 'tool.search':
      return (
        <Row tone="plain" tag="검색">
          <code>{e.query}</code>{' '}
          <small>
            {e.regex ? '정규식 · ' : ''}
            {e.path ? `${e.path} 안에서 · ` : ''}
            {e.matches === 0 ? '일치 없음' : `파일 ${e.files}개에서 ${e.matches}줄`}
          </small>
        </Row>
      );
    case 'memory.saved':
      return (
        <Row tone="skill" tag="기억">
          {e.text} {e.scope === 'repo' && <small>이 저장소</small>}
        </Row>
      );
    case 'engine.call':
      return (
        <Row tone={e.ok ? 'dim' : 'bad'} tag="엔진">
          {e.engine}{' '}
          <small>
            {e.model ? `${e.model} · ` : ''}
            {e.iteration ? `${e.iteration}회차 · ` : ''}
            {(e.durationMs / 1000).toFixed(1)}초{e.ok ? '' : ` · 실패${e.error ? `(${ERROR_LABEL[e.error]})` : ''}`}
          </small>
        </Row>
      );
    case 'turn.failed':
      return (
        <Row tone="bad" tag="중단">
          <b className="pre">{e.reason}</b>
        </Row>
      );
    case 'run.completed':
      return (
        <Row tone="ok" tag="완료">
          <b>SOP 의 모든 단계를 마쳤습니다</b>
        </Row>
      );
    case 'run.stopped':
      return (
        <Row tone="warn" tag="멈춤">
          <b>사용자가 실행을 멈췄습니다</b>
        </Row>
      );
    case 'run.resumed':
      return (
        <Row tone="ok" tag="재개">
          <b>끝내지 못한 단계부터 다시 실행합니다</b>
        </Row>
      );
    case 'repo.attached':
      return (
        <Row tone="info" tag="저장소">
          <code>{e.source}</code>
          <small>
            {e.baseBranch ? `${e.baseBranch} @ ` : ''}
            {e.base.slice(0, 12)} 을(를) 작업 폴더로 가져왔습니다 · 결과 브랜치 {e.branch}
            {e.dirty > 0 && ` · 원본의 커밋되지 않은 변경 ${e.dirty}개는 포함되지 않았습니다`}
          </small>
        </Row>
      );
    case 'reference.attached':
      return (
        <Row tone="info" tag="참조 문서">
          <b>
            참조 문서 연결: 항상 {e.always.length}개, 필요 시 {e.onDemand}개
          </b>
          <small>
            <code>{e.folder}</code>
            {e.always.length > 0 && ` · 항상: ${e.always.join(', ')}`}
            {e.demoted.length > 0 &&
              ` · 필요 시 참조로 옮김: ${e.demoted.map((d) => `${d.path}(${DEMOTE_REASON[d.reason]})`).join(', ')}`}
            {e.skipped.length > 0 &&
              ` · 제외: ${e.skipped.map((d) => `${d.path}(${SKIP_REASON[d.reason]})`).join(', ')}${e.skippedMore > 0 ? ` 외 ${e.skippedMore}개` : ''}`}
          </small>
        </Row>
      );
    case 'reference.read':
      return (
        <Row tone="plain" tag="참조">
          참조 문서 읽음: <code>{e.path}</code>
        </Row>
      );
    case 'repo.committed':
      return (
        <Row tone="ok" tag="커밋">
          <b>{e.message.split(/\r?\n/)[0]}</b>
          <small>
            {e.branch} · {e.commit.slice(0, 12)} · 파일 {e.files}개
            {e.secrets ? ` · 시크릿 경고 ${e.secrets}곳을 사람이 확인함` : ''}
          </small>
        </Row>
      );
    case 'repo.pushed':
      return (
        <Row tone="ok" tag="올림">
          <b>결과 브랜치를 올렸습니다</b>
          <small>
            {e.remote} · {e.branch} · {e.commit.slice(0, 12)}
            {e.by ? ` · ${e.by.name}` : ''}
          </small>
        </Row>
      );
    case 'step.skipped':
      return (
        <Row tone="dim" tag="건너뜀">
          <b>{roleName(e.role)}</b> <small>{e.detail}</small>
        </Row>
      );
    case 'review.checked':
      return (
        <Row tone={e.blocking > 0 ? 'bad' : 'ok'} tag="리뷰">
          <b>
            {e.blocking > 0
              ? `P1 지적 ${e.blocking}건 · ${e.round <= e.maxRounds ? '구현으로 되돌려 고칩니다' : '재작업 한도를 넘었습니다'}`
              : e.findings.length > 0
                ? `통과 · 지적 ${e.findings.length}건(P2~P5)은 커밋 전에 확인합니다`
                : '통과 · 지적 없음'}
          </b>{' '}
          <small>
            {e.round}번째 리뷰 · 재작업 최대 {e.maxRounds}번 · 리뷰는 실행을 막을 수만 있고 완료는 완료 조건이 판정합니다
          </small>
          {e.findings.length > 0 && <FindingList findings={e.findings} />}
        </Row>
      );
    case 'rework.started':
      return (
        <Row tone="warn" tag="재작업">
          <b>리뷰의 P1 지적을 고치러 되돌아갑니다</b> <small>{e.round}번째 재작업 · {roleName(e.role)}부터 다시</small>
        </Row>
      );
    case 'instructions.loaded':
      return (
        <Row tone="info" tag="저장소 지침">
          <b>{e.files.map((f) => f.path).join(', ')} 을(를) 이 실행의 규칙으로 읽었습니다</b>{' '}
          <small>
            {e.files.map((f) => `${f.path} ${f.chars.toLocaleString()}자${f.truncated ? '(앞부분만)' : ''}`).join(' · ')} · 실행 중에 고쳐도
            이 실행의 규칙은 바뀌지 않습니다
          </small>
        </Row>
      );
    case 'skill.read':
      return (
        <Row tone="skill" tag="스킬 참조">
          <code>
            {e.skill}/{e.file}
          </code>
        </Row>
      );
    case 'run.failed':
      return (
        <Row tone="bad" tag="실패">
          <b>{e.reason}</b>
        </Row>
      );
    default:
      return null;
  }
}

/** 타임라인의 단계 번호. 대화의 지시는 `t3` 처럼 번호가 붙어 있고, 대화로 이어 간 실행에는 SOP 의 단계도 남아 있다. */
function stepNumber(sop: Sop, stepId: string): string {
  const turn = /^t(\d+)$/.exec(stepId);
  if (turn) return turn[1];
  const index = sop.steps.findIndex((s) => s.id === stepId);
  return index >= 0 ? String(index + 1) : '·';
}

export function Timeline({ sop, events, filterRole, restorer }: { sop: Sop; events: RunEvent[]; filterRole: string | null; restorer?: Restorer }) {
  const roleName = (id: string) => sop.roles.find((r) => r.id === id)?.name ?? id;
  // 새 이벤트가 오면 맨 아래를 따라가되, 위로 올려 읽는 중이면 그대로 둔다.
  const scroll = useStickToBottom<HTMLDivElement>(events.length);

  const visible = events.filter((e) => {
    // 호출 시작은 상태 바에 보이고, 끝나면 `engine.call` 이 남는다.
    if (e.type === 'step.completed' || e.type === 'engine.started') return false;
    if (!filterRole) return true;
    if (e.type === 'handoff') return e.from === filterRole || e.to === filterRole;
    return !('role' in e) || e.role === filterRole;
  });

  if (events.length === 0) {
    return (
      <div className="empty">
        <b>아직 실행 기록이 없습니다</b>
        <span>위에서 목표를 적고 실행을 누르면, 역할 사이의 전달과 하네스의 판정이 여기에 순서대로 쌓입니다.</span>
      </div>
    );
  }

  return (
    <div className="timeline" ref={scroll.ref} onScroll={scroll.onScroll}>
      {visible.map((e) =>
        e.type === 'step.started' ? (
          <div key={e.seq} className="tl-step">
            <i>{stepNumber(sop, e.stepId)}</i>
            <b>{e.title}</b>
            <span>{roleName(e.role)}</span>
          </div>
        ) : (
          <EventRow key={e.seq} e={e} roleName={roleName} restorer={restorer} />
        ),
      )}
    </div>
  );
}
