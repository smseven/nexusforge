'use client';

import { useEffect, useState } from 'react';
import { api } from '@/lib/api';
import { designDocument } from '@/lib/designPreview';
import type { DesignPreview } from '@/lib/types';

function DesignFrame({ runId, preview, version }: { runId: string; preview: DesignPreview; version: number }) {
  const [result, setResult] = useState<{ document?: string; error?: string } | null>(null);
  const [retry, setRetry] = useState(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: version·retry 는 다시 읽을 때를 알리는 값이다(파일이 바뀜, 다시 시도)
  useEffect(() => {
    let stale = false;
    setResult(null);
    api.file(runId, preview.path).then((file) => {
      if (stale) return;
      if (file.truncated) throw new Error('시안 파일이 너무 큽니다. 200 KB 이하로 줄여 다시 작성해 주세요.');
      if (!file.content.trim()) throw new Error('시안 파일이 비어 있습니다.');
      setResult({ document: designDocument(file.content) });
    }).catch((e: Error) => !stale && setResult({ error: e.message }));
    return () => { stale = true; };
  }, [runId, preview.path, version, retry]);

  if (!result) return <p className="panel-note" role="status">시안을 불러오는 중입니다…</p>;
  if (result.error) return (
    <div className="empty" role="alert">
      <b>{preview.title}을 볼 수 없습니다</b>
      <span>{result.error}</span>
      <span>반려 사유에 시안 보완을 요청한 뒤 재개할 수 있습니다.</span>
      <button type="button" className="btn" onClick={() => setRetry((n) => n + 1)}>다시 불러오기</button>
    </div>
  );
  return <iframe className="design-frame" title={preview.title} srcDoc={result.document} sandbox="" referrerPolicy="no-referrer" />;
}

/** 승인 이벤트에 지정된 HTML을 기존 가드레일 파일 조회로 가져온다. 앱 서버를 실행하지 않는다. */
export function DesignReview({ runId, previews, version }: { runId: string; previews: DesignPreview[]; version: number }) {
  const [selected, setSelected] = useState(0);
  const [mobile, setMobile] = useState(false);
  const preview = previews[selected] ?? previews[0];
  return (
    <section className="design-review" aria-label="승인용 설계 시안">
      <header className="design-review-head">
        <div>
          <b>설계 시안</b>
          <p>화면 구성과 스타일을 확인하고 오른쪽에서 승인하거나 반려해 주세요. 버튼 동작은 구현 후 확인합니다.</p>
        </div>
        <button type="button" className={`btn${mobile ? ' btn-primary' : ''}`} aria-pressed={mobile} onClick={() => setMobile((value) => !value)}>모바일 폭</button>
      </header>
      <nav className="design-tabs" aria-label="시안 선택">
        {previews.map((item, index) => (
          <button type="button" key={`${index}:${item.path}`} className={`btn${preview === item ? ' btn-primary' : ''}`}
            aria-pressed={preview === item} onClick={() => setSelected(index)}>{item.title}</button>
        ))}
      </nav>
      <code className="design-path">{preview.path}</code>
      <div className={`design-stage${mobile ? ' design-mobile' : ''}`}>
        <DesignFrame key={`${runId}:${preview.path}`} runId={runId} preview={preview} version={version} />
      </div>
    </section>
  );
}
