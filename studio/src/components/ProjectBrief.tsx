'use client';

import { useEffect, useRef, useState } from 'react';

import { api, ApiError } from '@/lib/api';
import type { BriefField, BriefFile, BriefTemplate, EngineInfo, HarnessPreset } from '@/lib/types';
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

const toFile = (v: ProjectBriefValue): BriefFile => ({
  summary: v.summary,
  fields: v.fields,
  picks: Object.fromEntries(Object.entries(v.picks).filter(([, id]) => id)),
});

export function ProjectBrief({
  templates,
  presets,
  engines,
  defaultEngine,
  folder,
  autoDraft = false,
  initial,
  restored,
  onApply,
  onClear,
  onClose,
}: {
  templates: BriefTemplate[];
  presets: HarnessPreset[];
  /** 초안을 써 줄 AI 엔진 */
  engines: EngineInfo[];
  defaultEngine: string;
  /** 브리프 파일(.nexus-brief.md)을 둘 폴더의 기본값: 연결한 저장소 경로 */
  folder: string;
  autoDraft?: boolean;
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
      const out = await api.draftBriefSections({ engine: draftEngine, summary: value.summary, ...value.fields, keep });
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
  const [idea, setIdea] = useState('');
  const [engine, setEngine] = useState(defaultEngine || (engines.find((e) => e.available)?.id ?? ''));
  const [working, setWorking] = useState<string | null>(null);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);
  const [filePath, setFilePath] = useState(folder);
  const [askOverwrite, setAskOverwrite] = useState(false);

  const run = async (label: string, work: () => Promise<string>) => {
    setWorking(label);
    setMessage(null);
    try {
      setMessage({ ok: true, text: await work() });
    } catch (e) {
      setMessage({ ok: false, text: (e as Error).message });
    } finally {
      setWorking(null);
    }
  };

  /** 엔진이 쓴 초안으로 칸을 채운다. 채운 칸은 직접 고친 칸으로 보아 템플릿을 바꿔도 덮어쓰지 않는다. */
  const fillDraft = () =>
    run('draft', async () => {
      const draft = await api.draftBrief(engine, undefined, idea, value.fields);
      setValue((v) => {
        const fields = { ...v.fields };
        const edited = new Set(v.edited);
        for (const f of FIELDS) {
          if (draft.fields[f.id]?.trim()) {
            fields[f.id] = draft.fields[f.id];
            edited.add(f.id);
          }
        }
        edited.add('summary');
        return { ...v, summary: draft.summary, fields, edited: [...edited] };
      });
      return '초안을 채웠습니다. 사실과 다른 곳과 "(가정)" 표시를 확인하고 고친 뒤 적용하세요.';
    });

  const numberPrd = () =>
    run('number', async () => {
      const r = await api.numberRequirements(value.fields.prd);
      if (r.added > 0) edit('prd', r.prd);
      return r.added > 0
        ? `인수 조건 ${r.added}개에 ID 를 붙였습니다(모두 ${r.total}개). 완료 게이트가 이 ID 로 테스트를 찾습니다.`
        : r.total > 0
          ? `이미 모든 인수 조건에 ID 가 있습니다(${r.total}개).`
          : '"인수 조건" 제목 아래의 목록을 찾지 못했습니다. PRD 에 "### 인수 조건" 절을 두세요.';
    });

  const loadFile = () =>
    run('load', async () => {
      const { brief, file } = await api.loadBriefFile(filePath);
      if (!brief) return `${file} 이(가) 이 폴더에 없습니다.`;
      const picks = { ...emptyBrief().picks, ...brief.picks };
      const fields = { ...emptyBrief().fields, ...brief.fields };
      // 파일에서 읽은 내용은 사람이 쓴 것이다. 템플릿을 바꿔도 덮어쓰지 않는다.
      const edited = (['summary', ...FIELDS.map((f) => f.id)] as ProjectBriefValue['edited']).filter((k) => (k === 'summary' ? brief.summary : fields[k as BriefField]).trim());
      setValue({ picks, summary: brief.summary, fields, edited });
      return `${file} 을(를) 불러왔습니다.`;
    });

  const saveFile = (overwrite: boolean) =>
    run('save', async () => {
      setAskOverwrite(false);
      try {
        const { path } = await api.saveBriefFile(filePath, toFile(value), overwrite);
        return `${path} 에 저장했습니다. 저장소에 커밋하면 함께 쓰는 사람도 불러올 수 있습니다.`;
      } catch (e) {
        if (e instanceof ApiError && e.body.exists) {
          setAskOverwrite(true);
          return '같은 이름의 파일이 이미 있고 내용이 다릅니다. 덮어쓸지 골라 주세요.';
        }
        throw e;
      }
    });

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

  // 목표 칸 옆의 AI 버튼으로 열었으면 한 번만 곧바로 초안을 받는다.
  const autoStarted = useRef(false);
  useEffect(() => {
    if (autoDraft && !autoStarted.current && draftEngine && value.summary.trim()) {
      autoStarted.current = true;
      void draftWithAi();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [autoDraft]);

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
            <div className="field" role="group" aria-label="AI 초안">
              <span>AI 초안 (선택)</span>
              <small className="field-hint">한두 줄 아이디어를 적으면 고른 템플릿을 바탕으로 엔진이 PRD 와 인수 조건(AC-1, AC-2…) 초안을 씁니다. 다듬은 뒤 적용하세요.</small>
              <textarea value={idea} onChange={(e) => setIdea(e.target.value)} rows={3} maxLength={2000} placeholder="예: 동네 빵집이 하루 전에 빵을 예약받는 웹앱. 사장님 한 명이 관리." aria-label="아이디어" />
              <div className="field-row">
                <select className="select" value={engine} onChange={(e) => setEngine(e.target.value)} aria-label="초안을 쓸 엔진" disabled={working !== null}>
                  {engines.map((e) => (
                    <option key={e.id} value={e.id} disabled={!e.available}>
                      {e.name}
                      {e.available ? '' : ' (미설치)'}
                    </option>
                  ))}
                </select>
                <button type="button" className="btn" onClick={() => void fillDraft()} disabled={working !== null || !idea.trim() || !engine}>
                  {working === 'draft' ? '쓰는 중…' : '초안 채우기'}
                </button>
              </div>
            </div>
            <div className="field" role="group" aria-label="브리프 파일">
              <span>브리프 파일 (.nexus-brief.md)</span>
              <small className="field-hint">프로젝트 폴더에 저장해 두면 브라우저나 PC 가 바뀌어도 같은 브리프로 시작합니다.</small>
              <input value={filePath} onChange={(e) => setFilePath(e.target.value)} placeholder="프로젝트(저장소) 폴더 경로" aria-label="브리프 파일 폴더" spellCheck={false} />
              <div className="field-row">
                <button type="button" className="btn" onClick={() => void loadFile()} disabled={working !== null || !filePath.trim()}>
                  불러오기
                </button>
                <button type="button" className="btn" onClick={() => void saveFile(false)} disabled={working !== null || !filePath.trim() || !value.summary.trim()}>
                  저장
                </button>
                {askOverwrite && (
                  <button type="button" className="btn btn-danger" onClick={() => void saveFile(true)} disabled={working !== null}>
                    덮어쓰기
                  </button>
                )}
              </div>
            </div>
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
                  {f.id === 'prd' && (
                    <button type="button" className="link" onClick={() => void numberPrd()} disabled={working !== null || !value.fields.prd.trim()} title="인수 조건 목록에서 ID 가 없는 항목에 AC-1, AC-2… 를 붙입니다.">
                      요구사항 번호 붙이기
                    </button>
                  )}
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
            {message ? (
              <span className={message.ok ? 'msg-ok' : 'msg-bad'} role="status">
                {message.text}
              </span>
            ) : tooLong ? (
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
