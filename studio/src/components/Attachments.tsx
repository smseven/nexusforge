'use client';

import { useEffect, useRef, useState } from 'react';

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

export const sizeLabel = (bytes: number) =>
  bytes >= 1_048_576 ? `${(bytes / 1_048_576).toFixed(1)}MB` : `${Math.max(1, Math.round(bytes / 1024))}KB`;

let nextFileId = 1;

/** 파일 내용을 base64(data URL)로 읽는다. 서버가 머리를 떼고 내용으로 형식을 판정한다. */
export const readFile = (file: File) =>
  new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(new Error(`${file.name} 을(를) 읽지 못했습니다`));
    reader.readAsDataURL(file);
  });

/** 붙인 자료를 서버에 보낼 형태로 바꾼다. */
export const encodeFiles = (files: PendingFile[]) =>
  Promise.all(files.map(async (f) => ({ name: f.name, data: await readFile(f.file) })));

/**
 * 자료 붙이기: 고르거나 붙여 넣거나 끌어다 놓은 파일을 확인해 목록에 둔다. 받을 수 없는 것은 이유를 알려 주고 뺀다.
 * `mediaKinds` 는 지금 엔진이 글과 함께 받는 자료 종류(image, pdf)다. 글·코드 파일은 엔진과 무관하게 받는다.
 */
export function useAttachments(mediaKinds: string[], engineName: string) {
  const [files, setFiles] = useState<PendingFile[]>([]);
  const [error, setError] = useState<string | null>(null);

  // 화면을 떠날 때 미리보기 주소를 놓아준다.
  const latest = useRef(files);
  latest.current = files;
  useEffect(() => () => latest.current.forEach((f) => f.preview && URL.revokeObjectURL(f.preview)), []);

  const attach = async (incoming: File[]) => {
    if (incoming.length === 0) return;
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
      } else if (latest.current.length + accepted.length >= MAX_FILES) {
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
    setError(problems.length > 0 ? problems.join('\n') : null);
  };

  const remove = (id: number) =>
    setFiles((list) => {
      const gone = list.find((f) => f.id === id);
      if (gone?.preview) URL.revokeObjectURL(gone.preview);
      return list.filter((f) => f.id !== id);
    });

  const clear = () => {
    latest.current.forEach((f) => f.preview && URL.revokeObjectURL(f.preview));
    setFiles([]);
    setError(null);
  };

  return { files, error, attach, remove, clear };
}

/** 붙여 둔 자료의 작은 카드 목록 */
export function PendingFiles({ files, onRemove, disabled = false }: { files: PendingFile[]; onRemove: (id: number) => void; disabled?: boolean }) {
  if (files.length === 0) return null;
  return (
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
          <button type="button" onClick={() => onRemove(f.id)} disabled={disabled} aria-label={`${f.name} 빼기`}>
            ×
          </button>
        </li>
      ))}
    </ul>
  );
}
