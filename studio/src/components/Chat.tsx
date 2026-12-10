'use client';

import { useEffect, useRef, useState } from 'react';

import type { AttachmentInfo, RunEvent, Sop } from '@/lib/types';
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
  'tool.search',
  'reference.read',
  'tool.command',
  'skill.loaded',
  'memory.saved',
  'guardrail.blocked',
  'hook.result',
  'selfheal.retry',
  'circuit.open',
]);

/** 서버가 받는 한도와 같다. 여기서 먼저 걸러 올리기 전에 알려 준다. */
const MAX_FILES = 8;
const LIMIT_MB = { image: 5, pdf: 20, text: 1 } as const;
const IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp'];

type FileKind = 'image' | 'pdf' | 'text';

/** 보내기 전에 붙여 둔 자료 */
export interface PendingFile {
  id: number;
  name: string;
  file: File;
  kind: FileKind;
  /** 이미지 미리보기 주소 */
  preview?: string;
}

function kindOf(file: File): FileKind | null {
  if (IMAGE_TYPES.includes(file.type)) return 'image';
  // 다른 이미지 형식(BMP, HEIC, SVG 등)은 엔진이 받지 않는다. SVG 는 글로 넘길 수 있다.
  if (file.type.startsWith('image/') && file.type !== 'image/svg+xml') return null;
  if (file.type === 'application/pdf' || file.name.toLowerCase().endsWith('.pdf')) return 'pdf';
  return 'text';
}

const sizeLabel = (bytes: number) => (bytes >= 1_048_576 ? `${(bytes / 1_048_576).toFixed(1)}MB` : `${Math.max(1, Math.round(bytes / 1024))}KB`);

let nextFileId = 1;

export function Chat({
  sop,
  events,
  busy,
  engineName,
  blocked,
  mediaKinds,
  attachmentUrl,
  onSend,
  onStop,
}: {
  sop: Sop;
  events: RunEvent[];
  busy: boolean;
  engineName: string;
  /** 보낼 수 없는 이유. 없으면 보낼 수 있다. */
  blocked: string | null;
  /** 지금 엔진이 글과 함께 받는 자료 종류(image, pdf). 글·코드 파일은 엔진과 무관하게 넘길 수 있다. */
  mediaKinds: string[];
  /** 보낸 자료의 내용을 볼 주소. 대화가 아직 없으면 null. */
  attachmentUrl: ((name: string) => string) | null;
  /** 지시를 보낸다. 서버가 받았으면 true. 실패하면 false 를 돌려주고, 이유는 화면 위쪽에 따로 표시한다. */
  onSend: (text: string, files: PendingFile[]) => Promise<boolean>;
  onStop: () => void;
}) {
  const [text, setText] = useState('');
  const [files, setFiles] = useState<PendingFile[]>([]);
  const [fileError, setFileError] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [sending, setSending] = useState(false);
  const picker = useRef<HTMLInputElement>(null);
  const roleName = (id: string) => sop.roles.find((r) => r.id === id)?.name ?? id;
  // 새 활동이 오면 맨 아래를 따라가되, 위로 올려 읽는 중이면 그대로 둔다.
  const scroll = useStickToBottom<HTMLDivElement>(`${events.length}:${busy}`);

  // 화면을 떠날 때 미리보기 주소를 놓아준다.
  const latest = useRef(files);
  latest.current = files;
  useEffect(() => () => latest.current.forEach((f) => f.preview && URL.revokeObjectURL(f.preview)), []);

  /** 고르거나 붙여 넣거나 끌어다 놓은 파일을 붙인다. 받을 수 없는 것은 이유를 알려 주고 뺀다. */
  const attach = async (incoming: File[]) => {
    if (incoming.length === 0 || blocked) return;
    const problems: string[] = [];
    const accepted: PendingFile[] = [];
    for (const file of incoming) {
      const kind = kindOf(file);
      const name = file.name || '붙여 넣은 자료';
      // 글로 넘길 파일은 앞부분을 읽어 이진 파일(zip, 실행 파일, 오피스 문서)인지 본다. 서버도 같은 기준으로 거절한다.
      const binary = kind === 'text' && new Uint8Array(await file.slice(0, 8192).arrayBuffer()).includes(0);
      if (binary) {
        problems.push(`${name}: 읽을 수 없는 형식입니다. 이미지, PDF, 글·코드 파일을 넘길 수 있습니다`);
      } else if (!kind) {
        problems.push(`${name}: 이 이미지 형식은 넘길 수 없습니다 (PNG, JPEG, GIF, WebP 만 됩니다)`);
      } else if (kind !== 'text' && !mediaKinds.includes(kind)) {
        problems.push(`${name}: ${engineName} 은(는) ${kind === 'image' ? '이미지' : 'PDF'}를 받을 수 없습니다. 글·코드 파일은 넘길 수 있습니다`);
      } else if (file.size > LIMIT_MB[kind] * 1_048_576) {
        problems.push(`${name}: 너무 큽니다 (${sizeLabel(file.size)}). ${LIMIT_MB[kind]}MB 까지 넘길 수 있습니다`);
      } else if (file.size === 0) {
        problems.push(`${name}: 빈 파일입니다`);
      } else if (files.length + accepted.length >= MAX_FILES) {
        problems.push(`${name}: 한 번에 ${MAX_FILES}개까지 넘길 수 있습니다`);
      } else {
        // 붙여 넣은 화면 캡처는 이름이 모두 image.png 라, 구분되게 시각을 붙인다.
        const pasted = kind === 'image' && /^image\.\w+$/.test(file.name);
        const stamp = new Date().toTimeString().slice(0, 8).replaceAll(':', '');
        accepted.push({
          id: nextFileId++,
          name: pasted ? `붙여넣은 이미지 ${stamp}-${accepted.length + 1}.${file.name.split('.').pop()}` : name,
          file,
          kind,
          preview: kind === 'image' ? URL.createObjectURL(file) : undefined,
        });
      }
    }
    if (accepted.length > 0) setFiles((list) => [...list, ...accepted]);
    setFileError(problems.length > 0 ? problems.join('\n') : null);
  };

  const remove = (id: number) =>
    setFiles((list) => {
      const gone = list.find((f) => f.id === id);
      if (gone?.preview) URL.revokeObjectURL(gone.preview);
      return list.filter((f) => f.id !== id);
    });

  const send = async (value: string) => {
    const trimmed = value.trim();
    if ((!trimmed && files.length === 0) || busy || blocked || sending) return;
    // 직접 보낸 지시는 항상 보이게 맨 아래로 간다.
    scroll.stick();
    setSending(true);
    const ok = await onSend(trimmed, files);
    setSending(false);
    // 보내지 못했으면 적은 글과 붙인 자료를 그대로 둔다. 다시 고르지 않아도 된다.
    if (!ok) return;
    files.forEach((f) => f.preview && URL.revokeObjectURL(f.preview));
    setFiles([]);
    setFileError(null);
    setText('');
  };

  const items = events.filter(
    (e) => e.type === 'chat.user' || e.type === 'agent.message' || e.type === 'turn.failed' || ACTIVITY.has(e.type),
  );

  const sent = (attachments: AttachmentInfo[]) =>
    attachmentUrl && (
      <div className="bubble-files">
        {attachments.map((a) =>
          a.kind === 'image' ? (
            <a key={a.name} href={attachmentUrl(a.name)} target="_blank" rel="noreferrer" title={`${a.name} · 눌러서 크게 봅니다`}>
              {/* eslint-disable-next-line @next/next/no-img-element */}
              <img src={attachmentUrl(a.name)} alt={a.name} />
            </a>
          ) : (
            <a key={a.name} className="file-chip" href={attachmentUrl(a.name)} target="_blank" rel="noreferrer" title="눌러서 엽니다">
              <b>{a.kind === 'pdf' ? 'PDF' : '글'}</b>
              <span>{a.name}</span>
              <small>{sizeLabel(a.bytes)}</small>
            </a>
          ),
        )}
      </div>
    );

  return (
    <div
      className={`chat${dragging ? ' is-dragging' : ''}`}
      onDragOver={(e) => {
        if (!e.dataTransfer.types.includes('Files')) return;
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDragging(false);
      }}
      onDrop={(e) => {
        if (!e.dataTransfer.types.includes('Files')) return;
        e.preventDefault();
        setDragging(false);
        void attach([...e.dataTransfer.files]);
      }}
    >
      <div className="chat-thread" ref={scroll.ref} onScroll={scroll.onScroll}>
        {items.length === 0 && (
          <div className="chat-empty">
            <b>무엇을 만들까요?</b>
            <span>
              {engineName} 이(가) 격리된 작업 폴더에서 일합니다. 파일 쓰기와 명령 실행은 모두 하네스 검사를 통과해야 수행됩니다.
            </span>
            <div className="chat-examples">
              {EXAMPLES.map((ex) => (
                <button key={ex} onClick={() => void send(ex)} disabled={busy || !!blocked}>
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
                {e.attachments && e.attachments.length > 0 && sent(e.attachments)}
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

      {dragging && <div className="chat-drop">여기에 놓으면 자료로 붙입니다</div>}

      <form
        className="chat-input"
        onSubmit={(ev) => {
          ev.preventDefault();
          void send(text);
        }}
      >
        <div className="composer">
          {files.length > 0 && (
            <ul className="composer-files" aria-label="붙인 자료">
              {files.map((f) => (
                <li key={f.id} className={f.kind === 'image' ? 'is-image' : ''} title={`${f.name} · ${sizeLabel(f.file.size)}`}>
                  {f.preview ? (
                    // eslint-disable-next-line @next/next/no-img-element
                    <img src={f.preview} alt={f.name} />
                  ) : (
                    <>
                      <b>{f.kind === 'pdf' ? 'PDF' : '글'}</b>
                      <span>{f.name}</span>
                      <small>{sizeLabel(f.file.size)}</small>
                    </>
                  )}
                  <button type="button" onClick={() => remove(f.id)} aria-label={`${f.name} 빼기`}>
                    ×
                  </button>
                </li>
              ))}
            </ul>
          )}
          {fileError && (
            <p className="composer-error" role="alert">
              {fileError}
            </p>
          )}
          <textarea
            value={text}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
                e.preventDefault();
                void send(text);
              }
            }}
            onPaste={(e) => {
              // 클립보드에 이미지나 파일이 있으면 자료로 붙인다. 글만 있으면 평소처럼 붙여 넣는다.
              const pasted = [...e.clipboardData.files];
              if (pasted.length === 0) return;
              e.preventDefault();
              void attach(pasted);
            }}
            placeholder={blocked ?? '지시를 입력하세요. Enter 로 보내고 Shift+Enter 로 줄을 바꿉니다. 이미지는 붙여 넣거나 끌어다 놓을 수 있습니다.'}
            rows={3}
            disabled={!!blocked}
            aria-label="지시 입력"
          />
          <div className="composer-bar">
            <input
              ref={picker}
              type="file"
              multiple
              hidden
              aria-label="자료 파일"
              onChange={(e) => {
                void attach([...(e.target.files ?? [])]);
                // 같은 파일을 다시 고를 수 있게 비운다.
                e.target.value = '';
              }}
            />
            <button
              type="button"
              className="composer-add"
              onClick={() => picker.current?.click()}
              disabled={!!blocked}
              title="이미지, PDF, 글·코드 파일을 골라 붙입니다. 붙여 넣거나 끌어다 놓아도 됩니다."
              aria-label="자료 붙이기"
            >
              +
            </button>
            <small className="composer-hint">
              {mediaKinds.length > 0 ? '이미지 · PDF · 글 파일' : '글 · 코드 파일 (이 엔진은 이미지를 받지 않습니다)'}
            </small>
            {busy ? (
              <button type="button" className="btn" onClick={onStop}>
                중단
              </button>
            ) : (
              <button type="submit" className="btn btn-primary" disabled={(!text.trim() && files.length === 0) || !!blocked || sending}>
                보내기
              </button>
            )}
          </div>
        </div>
      </form>
    </div>
  );
}
