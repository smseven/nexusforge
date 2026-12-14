'use client';

import { useState } from 'react';

import { api } from '@/lib/api';
import type { BriefField, BriefTemplate, EngineInfo, HarnessPreset } from '@/lib/types';
import { useDialog } from '@/lib/ui';

type Kind = BriefTemplate['kind'];

/** 사용자가 작성한 프로젝트 브리프. 템플릿에서 채운 초안을 고친 결과다. */
export interface ProjectBriefValue {
  picks: Record<Kind, string>;
  summary: string;
  fields: Record<BriefField, string>;
  /** 사용자가 직접 고친 칸. 템플릿을 바꿔도 이 칸은 덮어쓰지 않는다. */
  edited: (BriefField | 'summary')[];
}

const KINDS: { id: Kind; label: string; hint: string }[] = [
  { id: 'industry', label: '업종', hint: '무엇을 만드는지: 요구사항(PRD) 초안을 채웁니다' },
  { id: 'architecture', label: '아키텍처', hint: '어떤 구조로 만드는지: 구조와 스택 초안을 채웁니다' },
  { id: 'language', label: '언어 · 프레임워크', hint: '무엇으로 만드는지: 스택과 코딩 규칙을 채우고 하네스를 고릅니다' },
];

const FIELDS: { id: BriefField; heading: string; label: string; hint: string }[] = [
  { id: 'prd', heading: 'PRD', label: 'PRD (요구사항)', hint: '누가 왜 쓰는지, 핵심 기능, 지켜야 할 규칙, 범위 밖, 인수 조건' },
  { id: 'stack', heading: 'Design stack', label: 'Design stack (기술 스택)', hint: '언어, 프레임워크, 저장 방식, 테스트 도구, 쓸 수 없는 것' },
  { id: 'architecture', heading: 'Architecture', label: 'Architecture (구조)', hint: '계층과 의존 방향, 데이터 모델, API 계약, 파일 구성' },
  { id: 'convention', heading: 'Coding convention', label: 'Coding convention (코딩 규칙)', hint: '이름 짓기, 오류 처리, 테스트 작성 방식, 금지 사항' },
];

const DRAFT_KEY = 'nexusforge.brief';
/** 서버가 받는 한도(문자). 넘으면 실행을 시작할 수 없다. */
const LIMIT = 20_000;

export const emptyBrief = (): ProjectBriefValue => ({
  picks: { industry: '', architecture: '', language: '' },
  summary: '',
  fields: { prd: '', stack: '', architecture: '', convention: '' },
  edited: [],
});

/** 브리프를 실행에 넘길 한 덩어리의 글로 조립한다. 첫 줄은 한 줄 요약이다. */
export function assembleBrief(v: ProjectBriefValue): string {
  const parts = [v.summary.trim()];
  for (const f of FIELDS) {
    const body = v.fields[f.id].trim();
    if (body) parts.push(`## ${f.heading}\n${body}`);
  }
  return parts.filter(Boolean).join('\n\n');
}

export function saveDraft(v: ProjectBriefValue) {
  try {
    localStorage.setItem(DRAFT_KEY, JSON.stringify(v));
  } catch {
    // 저장소를 쓸 수 없어도 적용은 된다.
  }
}

/** 지난번에 적용한 브리프. 형식이 맞지 않으면 없는 것으로 본다. */
export function loadDraft(): ProjectBriefValue | null {
  try {
    const v = JSON.parse(localStorage.getItem(DRAFT_KEY) ?? 'null') as ProjectBriefValue | null;
    if (!v || typeof v.summary !== 'string' || !v.fields || !v.picks || !Array.isArray(v.edited)) return null;
    return { ...emptyBrief(), ...v, fields: { ...emptyBrief().fields, ...v.fields }, picks: { ...emptyBrief().picks, ...v.picks } };
  } catch {
    return null;
  }
}

export function ProjectBrief({
  templates,
  presets,
  engines = [],
  defaultEngine = '',
  initial,
  restored,
  onApply,
  onClear,
  onClose,
}: {
  templates: BriefTemplate[];
  presets: HarnessPreset[];
  /** AI 초안 작성에 쓸 수 있는 엔진 */
  engines?: EngineInfo[];
  /** 처음 골라 둘 엔진(지금 쓰는 엔진) */
  defaultEngine?: string;
  /** 지금 적용돼 있는 브리프, 또는 지난번에 쓴 것 */
  initial: ProjectBriefValue | null;
  /** `initial` 이 지난번에 쓴 것을 불러온 것인지 */
  restored: boolean;
  onApply: (value: ProjectBriefValue, harnessPreset: string | null) => void;
  /** 적용된 브리프가 있을 때만 준다 */
  onClear?: () => void;
  onClose: () => void;
}) {
  const [value, setValue] = useState<ProjectBriefValue>(() => initial ?? emptyBrief());
  const [withHarness, setWithHarness] = useState(true);
  const usable = engines.filter((e) => e.available);
  const [draftEngine, setDraftEngine] = useState(() => usable.find((e) => e.id === defaultEngine)?.id ?? usable[0]?.id ?? '');
  const [drafting, setDrafting] = useState(false);
  const [draftNote, setDraftNote] = useState<{ ok: boolean; text: string } | null>(null);
  // 엔진이 고른 하네스 프리셋. 언어 템플릿을 고르지 않았을 때 쓴다.
  const [aiHarness, setAiHarness] = useState<string | null>(null);

  /** 한 줄 요약을 엔진에게 보내 나머지 칸의 초안을 받는다. 사용자가 고친 칸은 그대로 두고 근거로만 넘긴다. */
  const draftWithAi = async () => {
    if (!draftEngine || !value.summary.trim()) return;
    setDrafting(true);
    setDraftNote(null);
    const keep = value.edited.filter((e): e is BriefField => e !== 'summary');
    try {
      const out = await api.draftBrief({ engine: draftEngine, summary: value.summary, ...value.fields, keep });
      setValue((v) => {
        const fields = { ...v.fields };
        for (const f of FIELDS) if (!v.edited.includes(f.id)) fields[f.id] = out.sections[f.id];
        return { ...v, fields };
      });
      setAiHarness(out.harness);
      const kept = keep.length > 0 ? ` 직접 고친 ${keep.length}개 칸은 그대로 두었습니다.` : '';
      setDraftNote({ ok: true, text: `AI 가 초안을 썼습니다. 읽고 고친 뒤 적용하세요.${kept}` });
    } catch (e) {
      setDraftNote({ ok: false, text: `초안을 받지 못했습니다: ${(e as Error).message}` });
    } finally {
      setDrafting(false);
    }
  };
  const dialog = useDialog<HTMLDivElement>(onClose);

  const pick = (kind: Kind, id: string) => templates.find((t) => t.kind === kind && t.id === id) ?? null;
  /** 고른 템플릿들의 같은 항목을 업종 → 아키텍처 → 언어 순으로 이어 붙인다. */
  const compose = (field: BriefField, picks: Record<Kind, string>) =>
    KINDS.map((k) => pick(k.id, picks[k.id])?.sections[field]?.trim())
      .filter(Boolean)
      .join('\n\n');

  // 템플릿을 고르면, 사용자가 손대지 않은 칸만 새 초안으로 채운다.
  const choose = (kind: Kind, id: string) =>
    setValue((v) => {
      const picks = { ...v.picks, [kind]: v.picks[kind] === id ? '' : id };
      const fields = { ...v.fields };
      for (const f of FIELDS) if (!v.edited.includes(f.id)) fields[f.id] = compose(f.id, picks);
      const summary = v.edited.includes('summary') ? v.summary : (pick('industry', picks.industry)?.summary ?? '');
      return { ...v, picks, fields, summary };
    });

  const edit = (field: BriefField | 'summary', text: string) =>
    setValue((v) => ({
      ...v,
      ...(field === 'summary' ? { summary: text } : { fields: { ...v.fields, [field]: text } }),
      edited: v.edited.includes(field) ? v.edited : [...v.edited, field],
    }));

  const refill = (field: BriefField) =>
    setValue((v) => ({
      ...v,
      fields: { ...v.fields, [field]: compose(field, v.picks) },
      edited: v.edited.filter((e) => e !== field),
    }));

  const harnessId = pick('language', value.picks.language)?.harness ?? aiHarness;
  const harness = presets.find((p) => p.id === harnessId) ?? null;
  const length = assembleBrief(value).length;
  const tooLong = length > LIMIT;
  const ready = value.summary.trim() !== '' && !tooLong;

  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div ref={dialog} className="modal modal-wide" role="dialog" aria-modal="true" aria-label="프로젝트 설정">
        <header className="modal-head">
          <div>
            <h2>프로젝트 설정</h2>
            <p>
              업종·아키텍처·언어를 고르면 PRD, design stack, 아키텍처, 코딩 규칙의 초안이 채워집니다. 한 줄 요약만 적고 "AI 로 나머지 채우기"를 누르면 AI 가 요약의 의도를 읽어 초안을 씁니다. 고쳐 쓴 뒤 적용하면 SOP 의 목표와 대화의 프로젝트 브리프로 전달됩니다.
            </p>
          </div>
          <button className="btn btn-ghost" onClick={onClose} aria-label="닫기">
            닫기
          </button>
        </header>

        <div className="modal-body">
          <section className="gen-form">
            {restored && <p className="panel-note brief-restored">지난번에 적용한 내용을 불러왔습니다.</p>}
            {KINDS.map((k) => {
              const list = templates.filter((t) => t.kind === k.id);
              return (
                <div key={k.id} className="field" role="group" aria-label={k.label}>
                  <span>{k.label}</span>
                  <small className="field-hint">{k.hint}</small>
                  <div className="preset-list">
                    {list.length === 0 && <small className="field-hint">templates/brief/{k.id} 에 템플릿이 없습니다.</small>}
                    {list.map((t) => (
                      <button
                        key={t.id}
                        type="button"
                        className={`preset brief-pick${value.picks[k.id] === t.id ? ' is-on' : ''}`}
                        aria-pressed={value.picks[k.id] === t.id}
                        onClick={() => choose(k.id, t.id)}
                      >
                        <div>
                          <b>{t.name}</b>
                          <small>{t.description}</small>
                        </div>
                      </button>
                    ))}
                  </div>
                </div>
              );
            })}
          </section>

          <section className="brief-form">
            <label className="field">
              <span>한 줄 요약 (필수)</span>
              <input
                value={value.summary}
                onChange={(e) => edit('summary', e.target.value)}
                placeholder="무엇을 만드는지 한 문장으로. 예: 사내 신청·승인 업무 도구 MVP"
                aria-label="한 줄 요약"
                disabled={drafting}
              />
            </label>
            <div className="brief-ai">
              <select
                className="select"
                value={draftEngine}
                onChange={(e) => setDraftEngine(e.target.value)}
                disabled={drafting || usable.length === 0}
                aria-label="초안을 쓸 AI 엔진"
              >
                {usable.length === 0 && <option value="">설치된 AI 엔진 없음</option>}
                {usable.map((e) => (
                  <option key={e.id} value={e.id}>
                    {e.name}
                  </option>
                ))}
              </select>
              <button
                type="button"
                className="btn"
                onClick={() => void draftWithAi()}
                disabled={drafting || !draftEngine || !value.summary.trim()}
                title={
                  !value.summary.trim()
                    ? '한 줄 요약을 먼저 적으세요.'
                    : '한 줄 요약의 의도를 읽어 PRD, 스택, 구조, 코딩 규칙 초안을 AI 가 씁니다. 직접 고친 칸은 그대로 두고 근거로만 씁니다.'
                }
              >
                {drafting ? 'AI 가 쓰는 중…' : 'AI 로 나머지 채우기'}
              </button>
              {draftNote && <small className={draftNote.ok ? 'msg-dim' : 'msg-bad'}>{draftNote.text}</small>}
            </div>
            {FIELDS.map((f) => (
              <div key={f.id} className="field">
                <span className="brief-label">
                  <label htmlFor={`brief-${f.id}`}>{f.label}</label>
                  {value.edited.includes(f.id) && (
                    <button type="button" className="link" onClick={() => refill(f.id)} title="직접 고친 내용을 버리고 고른 템플릿의 초안으로 되돌립니다.">
                      템플릿으로 되돌리기
                    </button>
                  )}
                </span>
                <textarea
                  id={`brief-${f.id}`}
                  value={value.fields[f.id]}
                  onChange={(e) => edit(f.id, e.target.value)}
                  placeholder={f.hint}
                  readOnly={drafting}
                  aria-label={f.label}
                  rows={f.id === 'prd' ? 12 : 8}
                  spellCheck={false}
                />
              </div>
            ))}
          </section>
        </div>

        <footer className="modal-foot">
          <div className="foot-msg">
            {tooLong ? (
              <span className="msg-bad">
                너무 깁니다: {length.toLocaleString()}자 / {LIMIT.toLocaleString()}자. 줄여야 적용할 수 있습니다.
              </span>
            ) : harness ? (
              <label className="brief-harness">
                <input type="checkbox" checked={withHarness} onChange={(e) => setWithHarness(e.target.checked)} />
                하네스도 함께 적용: <b>{harness.name}</b> · 표준
              </label>
            ) : (
              <span className="msg-dim">언어를 고르면 맞는 하네스 프리셋을 함께 적용할 수 있습니다. {length.toLocaleString()}자</span>
            )}
          </div>
          {onClear && (
            <button className="btn" onClick={onClear} title="브리프를 해제하고 한 줄 목표로 돌아갑니다.">
              해제
            </button>
          )}
          <button
            className="btn btn-primary"
            disabled={!ready}
            title={value.summary.trim() === '' ? '한 줄 요약을 적어야 적용할 수 있습니다.' : undefined}
            onClick={() => onApply(value, harness && withHarness ? harness.id : null)}
          >
            적용
          </button>
        </footer>
      </div>
    </div>
  );
}
