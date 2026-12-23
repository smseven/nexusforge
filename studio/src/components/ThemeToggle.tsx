'use client';

import { useEffect, useState } from 'react';

const STORE_KEY = 'nexusforge.theme';

type Theme = 'dark' | 'light';

/** 어두운 테마와 밝은 테마를 오간다. 고른 테마는 이 브라우저에 기억한다. */
export function ThemeToggle() {
  const [theme, setTheme] = useState<Theme>('dark');
  // 첫 화면 전에 `layout.tsx` 의 스크립트가 입혀 둔 테마를 읽는다.
  useEffect(() => setTheme(document.documentElement.dataset.theme === 'light' ? 'light' : 'dark'), []);

  const toggle = () => {
    const next: Theme = theme === 'dark' ? 'light' : 'dark';
    setTheme(next);
    if (next === 'light') document.documentElement.dataset.theme = 'light';
    else delete document.documentElement.dataset.theme;
    try {
      localStorage.setItem(STORE_KEY, next);
    } catch {
      // 기억하지 못해도 이번에는 바뀐다.
    }
  };

  const label = theme === 'dark' ? '밝은 테마로 바꾸기' : '어두운 테마로 바꾸기';
  return (
    <button type="button" className="btn theme-toggle" onClick={toggle} title={label} aria-label={label} aria-pressed={theme === 'light'}>
      <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
        {theme === 'dark' ? (
          <>
            <circle cx="12" cy="12" r="4" />
            <path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4" />
          </>
        ) : (
          <path d="M20 14.5A8 8 0 0 1 9.5 4a8 8 0 1 0 10.5 10.5z" />
        )}
      </svg>
    </button>
  );
}
