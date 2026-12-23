'use client';

import { useEffect, useState } from 'react';

import { api } from '@/lib/api';
import type { RemoteAccount, RemoteGrant, RemoteOverview, RemoteRole } from '@/lib/types';
import { copyText, useDialog } from '@/lib/ui';

const time = new Intl.DateTimeFormat('ko-KR', { month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hour12: false });

const ROLE_LABEL: Record<RemoteRole, string> = {
  member: 'member · 읽기와 실행',
  viewer: 'viewer · 읽기만',
};

/** 확인을 받는 중인 일. 확인하면 `run` 을 부른다. */
type Pending = { key: string; text: string; label: string; run: () => Promise<void> };

/** 서버가 만든 임시 비밀번호. 이 대화상자에서 한 번만 보여 주고, 닫으면 화면에서도 지운다. */
function PasswordDialog({ shown, loginUrl, onClose }: { shown: { id: string; password: string; reason: string }; loginUrl: string | null; onClose: () => void }) {
  // Esc 로도 닫지 않는다. 한 번만 보이는 비밀번호라, 실수로 닫으면 다시 재설정해야 한다. 닫는 길은 아래 버튼 하나다.
  const [escaped, setEscaped] = useState(false);
  const dialog = useDialog<HTMLDivElement>(() => setEscaped(true));
  const [copy, setCopy] = useState<'idle' | 'done' | 'failed'>('idle');
  // 바깥을 눌러도 닫지 않는다.
  return (
    <div className="modal-backdrop">
      <div ref={dialog} className="modal modal-narrow" role="dialog" aria-modal="true" aria-label="임시 비밀번호">
        <header className="modal-head">
          <div>
            <h2>임시 비밀번호 · {shown.id}</h2>
            <p>{shown.reason} 이 창을 닫으면 다시 볼 수 없습니다. 팀원에게 안전한 방법으로 전하세요.</p>
          </div>
        </header>
        <div className="history">
          <div className="remote-password">
            <output aria-label="임시 비밀번호">{shown.password}</output>
            <button type="button"
              className="btn"
              onClick={() => void copyText(shown.password).then((ok) => setCopy(ok ? 'done' : 'failed'))}
            >
              {copy === 'done' ? '복사했습니다' : '복사'}
            </button>
          </div>
          {copy === 'failed' && (
            <p className="panel-note" role="alert">
              복사하지 못했습니다(브라우저가 클립보드 쓰기를 막았습니다). 위의 비밀번호를 직접 선택해 복사하세요.
            </p>
          )}
          <p className="panel-note">
            팀원은 첫 로그인에서 이 비밀번호를 새 비밀번호(12자 이상)로 바꾸고 OTP 앱을 등록해야 다음으로 넘어갑니다.
            {loginUrl && (
              <>
                {' '}로그인 주소: <code>{loginUrl}</code>
              </>
            )}
          </p>
        </div>
        <footer className="modal-foot">
          <span className="foot-msg" role="status">
            {escaped ? 'Esc 로는 닫히지 않습니다. 비밀번호를 전한 뒤 버튼으로 닫으세요.' : ''}
          </span>
          <button type="button" className="btn btn-primary" onClick={onClose}>
            전달했습니다 · 닫기
          </button>
        </footer>
      </div>
    </div>
  );
}

/**
 * 원격 접속(remote.toml) 관리: 팀원 계정과 MCP 클라이언트 연결, remote.toml 의 프로젝트 목록.
 * 이 화면의 API 는 이 PC 의 Studio 에서만 부를 수 있다. 프로젝트 목록과 공개 주소는 remote.toml 파일로만 바꾼다.
 */
export function RemoteAccess({ onClose }: { onClose: () => void }) {
  const dialog = useDialog<HTMLDivElement>(onClose);
  const [view, setView] = useState<RemoteOverview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [pending, setPending] = useState<Pending | null>(null);
  const [password, setPassword] = useState<{ id: string; password: string; reason: string } | null>(null);
  const [adding, setAdding] = useState(false);
  const [draft, setDraft] = useState<{ id: string; name: string; email: string; role: RemoteRole }>({ id: '', name: '', email: '', role: 'member' });
  const [copied, setCopied] = useState<'idle' | 'done' | 'failed'>('idle');

  const reload = () =>
    api
      .remote()
      .then(setView)
      .catch((e: Error) => setError(e.message));

  // biome-ignore lint/correctness/useExhaustiveDependencies: 처음 열 때 한 번만 읽는다. 그 뒤로는 바꾼 뒤에 직접 다시 읽는다
  useEffect(() => {
    void reload();
  }, []);

  /** 서버에 한 가지 일을 시키고 목록을 다시 읽는다. */
  const act = async (work: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await work();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setPending(null);
      setBusy(false);
      await reload();
    }
  };

  const add = () =>
    act(async () => {
      const account = { ...draft, id: draft.id.trim(), name: draft.name.trim(), email: draft.email.trim() };
      const { password } = await api.addRemoteAccount(account);
      setPassword({ id: account.id, password, reason: `${account.name} 님을 팀원으로 더했습니다.` });
      setDraft({ id: '', name: '', email: '', role: 'member' });
      setAdding(false);
    });

  const ask = (key: string, text: string, label: string, run: () => Promise<void>) => setPending({ key, text, label, run });

  const resetPassword = (a: RemoteAccount) =>
    ask(`password:${a.id}`, `${a.name}(${a.id}) 의 비밀번호를 새 임시 비밀번호로 바꿉니다. 지금 비밀번호는 더 쓸 수 없고, 연결은 모두 끊깁니다.`, '재설정', async () => {
      const { password } = await api.resetRemotePassword(a.id);
      setPassword({ id: a.id, password, reason: `${a.name} 님의 비밀번호를 재설정했습니다.` });
    });

  const resetTotp = (a: RemoteAccount) =>
    ask(`totp:${a.id}`, `${a.name}(${a.id}) 의 OTP 등록을 지웁니다. 다음 로그인에서 OTP 앱을 다시 등록합니다.`, 'OTP 재설정', async () => {
      await api.resetRemoteTotp(a.id);
    });

  const disable = (a: RemoteAccount) =>
    ask(`disabled:${a.id}`, `${a.name}(${a.id}) 을(를) 비활성화합니다. 연결과 로그인한 브라우저가 바로 끊기고, 다시 활성화할 때까지 로그인할 수 없습니다.`, '비활성화', async () => {
      await api.setRemoteDisabled(a.id, true);
    });

  const revoke = (g: RemoteGrant, who: string) =>
    ask(`grant:${g.id}`, `${who} 의 ${g.clientName} 연결을 끊습니다. 그 클라이언트는 다시 로그인해야 합니다.`, '끊기', async () => {
      await api.revokeRemoteGrant(g.id);
    });

  /** 그 줄 아래에 펼치는 확인 */
  const confirmRow = (key: string) =>
    pending?.key === key && (
      <div className="history-confirm" role="alertdialog" aria-label="확인">
        <span>{pending.text}</span>
        <button type="button" className="btn btn-danger" onClick={() => void act(pending.run)} disabled={busy}>
          {busy ? '처리 중…' : pending.label}
        </button>
        <button type="button" className="btn" onClick={() => setPending(null)} disabled={busy}>
          취소
        </button>
      </div>
    );

  const nameOf = (accountId: string) => view?.accounts.find((a) => a.id === accountId)?.name ?? accountId;
  const loginUrl = view?.publicUrl ? `${view.publicUrl}/login` : null;

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: 대화 상자 바깥을 누르면 닫는 배경이다. 키보드로는 Esc 와 닫기 버튼으로 닫는다
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && !password && onClose()}>
      <div ref={dialog} className="modal" role="dialog" aria-modal="true" aria-label="원격 접속">
        <header className="modal-head">
          <div>
            <h2>원격 접속</h2>
            <p>팀원이 자기 MCP 클라이언트(Claude, Codex 등)로 이 PC 의 NexusForge 에 붙습니다. 팀원 계정과 연결을 여기서 관리합니다.</p>
          </div>
          <div className="remote-state">
            {view === null ? null : view.enabled ? (
              <>
                <span>
                  상태: <b className="msg-ok">켜짐</b> · <code>{view.mcpUrl}</code>
                </span>
                <button type="button" className="btn" onClick={() => void copyText(view.mcpUrl ?? '').then((ok) => setCopied(ok ? 'done' : 'failed'))}>
                  {copied === 'done' ? '복사했습니다' : copied === 'failed' ? '복사하지 못했습니다 · 직접 선택해 복사하세요' : '주소 복사'}
                </button>
              </>
            ) : (
              <span>
                상태: <b className="msg-warn">꺼짐</b>
              </span>
            )}
            <button type="button" className="btn btn-ghost" onClick={onClose}>
              닫기
            </button>
          </div>
        </header>

        <div className="history">
          {error && <p className="msg-bad">{error}</p>}
          {view === null && !error && <p className="panel-note">읽는 중…</p>}
          {view?.error && <p className="msg-bad">remote.toml: {view.error}</p>}

          {view && !view.enabled && (
            <section className="remote-section">
              <p className="panel-note">
                원격 접속이 꺼져 있습니다. 콘텐츠 폴더(NEXUS_ROOT)에 <code>remote.toml</code> 을 두고 서버를 다시 시작하면 켜집니다. 이 화면에서는 파일을 고치지 않습니다.
                공개 주소는 앞단 프록시가 내주는 <code>https://</code> 주소여야 합니다(시험용으로만 <code>http://127.0.0.1</code>).
              </p>
              <pre className="remote-example">{view.example}</pre>
            </section>
          )}

          {view?.enabled && (
            <>
              <section className="remote-section" aria-label="팀원">
                <div className="remote-section-head">
                  <h4>팀원</h4>
                  <button type="button" className="btn" onClick={() => setAdding((v) => !v)} aria-expanded={adding} disabled={busy}>
                    {adding ? '추가 취소' : '팀원 추가'}
                  </button>
                </div>
                {adding && (
                  <form
                    className="model-add"
                    onSubmit={(e) => {
                      e.preventDefault();
                      void add();
                    }}
                  >
                    <input className="goal" value={draft.id} onChange={(e) => setDraft({ ...draft, id: e.target.value })} placeholder="아이디 (영문 소문자·숫자·._-)" aria-label="새 팀원 아이디" spellCheck={false} autoComplete="off" />
                    <input className="goal" value={draft.name} onChange={(e) => setDraft({ ...draft, name: e.target.value })} placeholder="이름 (커밋 작성자)" aria-label="새 팀원 이름" autoComplete="off" />
                    <input className="goal" value={draft.email} onChange={(e) => setDraft({ ...draft, email: e.target.value })} placeholder="이메일 (커밋 작성자)" aria-label="새 팀원 이메일" spellCheck={false} autoComplete="off" />
                    <select className="select" value={draft.role} onChange={(e) => setDraft({ ...draft, role: e.target.value as RemoteRole })} aria-label="새 팀원 역할">
                      {(Object.keys(ROLE_LABEL) as RemoteRole[]).map((role) => (
                        <option key={role} value={role}>
                          {ROLE_LABEL[role]}
                        </option>
                      ))}
                    </select>
                    <button className="btn btn-primary" type="submit" disabled={busy || !draft.id.trim() || !draft.name.trim() || !draft.email.trim()}>
                      추가하고 임시 비밀번호 받기
                    </button>
                  </form>
                )}
                {view.accounts.length === 0 && <p className="panel-note">아직 팀원이 없습니다.</p>}
                <ul className="history-list remote-list">
                  {view.accounts.map((a) => (
                    <li key={a.id} className={a.disabled ? 'is-off' : ''}>
                      <code className="remote-id">{a.id}</code>
                      <b>{a.name}</b>
                      <span className="remote-email">{a.email}</span>
                      <select
                        className="select remote-role"
                        value={a.role}
                        onChange={(e) => void act(() => api.setRemoteRole(a.id, e.target.value as RemoteRole).then(() => undefined))}
                        disabled={busy}
                        aria-label={`${a.name} 역할`}
                      >
                        {(Object.keys(ROLE_LABEL) as RemoteRole[]).map((role) => (
                          <option key={role} value={role}>
                            {ROLE_LABEL[role]}
                          </option>
                        ))}
                      </select>
                      <small className="remote-when">{a.lastLoginTs ? `마지막 로그인 ${time.format(new Date(a.lastLoginTs))}` : '로그인한 적 없음'}</small>
                      {a.disabled && <span className="chip chip-bad">비활성</span>}
                      {!a.disabled && a.mustChangePassword && <span className="chip chip-warn" title="임시 비밀번호를 아직 바꾸지 않았습니다.">첫 로그인 전</span>}
                      {!a.disabled && !a.mustChangePassword && !a.hasTotp && <span className="chip chip-warn" title="다음 로그인에서 OTP 를 등록합니다.">OTP 미등록</span>}
                      <button type="button" className="btn btn-ghost" onClick={() => resetPassword(a)} disabled={busy || pending !== null} aria-label={`${a.name} 비밀번호 재설정`}>
                        비밀번호 재설정
                      </button>
                      <button type="button" className="btn btn-ghost" onClick={() => resetTotp(a)} disabled={busy || pending !== null || !a.hasTotp} aria-label={`${a.name} OTP 재설정`}>
                        OTP 재설정
                      </button>
                      {a.disabled ? (
                        <button type="button" className="btn" onClick={() => void act(() => api.setRemoteDisabled(a.id, false).then(() => undefined))} disabled={busy || pending !== null} aria-label={`${a.name} 다시 활성화`}>
                          다시 활성화
                        </button>
                      ) : (
                        <button type="button" className="btn btn-danger" onClick={() => disable(a)} disabled={busy || pending !== null} aria-label={`${a.name} 비활성화`}>
                          비활성화
                        </button>
                      )}
                      {confirmRow(`password:${a.id}`)}
                      {confirmRow(`totp:${a.id}`)}
                      {confirmRow(`disabled:${a.id}`)}
                    </li>
                  ))}
                </ul>
              </section>

              <section className="remote-section" aria-label="연결">
                <div className="remote-section-head">
                  <h4>연결</h4>
                </div>
                {view.grants.length === 0 && <p className="panel-note">연결된 클라이언트가 없습니다.</p>}
                <ul className="history-list remote-list">
                  {view.grants.map((g) => (
                    <li key={g.id}>
                      <b>
                        {g.accountId} · <span title="클라이언트가 등록할 때 스스로 적은 이름입니다(확인되지 않은 이름).">{g.clientName}</span>
                      </b>
                      <span className="remote-email">{g.scopes.join(' ')}</span>
                      <small className="remote-when">마지막 사용 {time.format(new Date(g.lastUsedTs))}</small>
                      <button type="button" className="btn btn-danger" onClick={() => revoke(g, nameOf(g.accountId))} disabled={busy || pending !== null} aria-label={`${g.accountId} ${g.clientName} 연결 끊기`}>
                        끊기
                      </button>
                      {confirmRow(`grant:${g.id}`)}
                    </li>
                  ))}
                </ul>
              </section>

              <section className="remote-section" aria-label="프로젝트">
                <div className="remote-section-head">
                  <h4>프로젝트 (remote.toml)</h4>
                </div>
                {view.projects.length === 0 && <p className="panel-note">remote.toml 에 프로젝트가 없습니다. 원격 실행은 빈 작업 폴더에서 시작합니다.</p>}
                <ul className="history-list remote-list">
                  {view.projects.map((p) => (
                    <li key={p.id}>
                      <code className="remote-id">{p.id}</code>
                      <b>{p.name}</b>
                      <code className="remote-path" title={p.repoPath}>
                        {p.repoPath}
                      </code>
                      <small>프리셋 {p.preset ?? '루트 harness.toml'}</small>
                      <small>{p.pushRemote ? `올리기 ${p.pushRemote}` : '올리기 없음'}</small>
                    </li>
                  ))}
                </ul>
                <p className="panel-note">프로젝트와 공개 주소는 remote.toml 파일에서 고칩니다. 프로젝트 목록은 서버를 다시 시작하지 않아도 반영됩니다.</p>
              </section>
            </>
          )}
        </div>
      </div>
      {password && <PasswordDialog shown={password} loginUrl={loginUrl} onClose={() => setPassword(null)} />}
    </div>
  );
}
