import type { Metadata } from 'next';
import { GeistMono } from 'geist/font/mono';
import { GeistSans } from 'geist/font/sans';

import './globals.css';

export const metadata: Metadata = {
  title: 'NexusForge Studio',
  description: 'SOP 기반 멀티 에이전트 개발 하네스',
};

const THEME_INIT = `try{if(localStorage.getItem('nexusforge.theme')==='light')document.documentElement.dataset.theme='light'}catch(e){}`;

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="ko" className={`${GeistSans.variable} ${GeistMono.variable}`} suppressHydrationWarning>
      <head>
        {/* 첫 화면이 그려지기 전에 지난번에 고른 테마를 입힌다. 고른 적이 없으면 어두운 테마다. */}
        {/* biome-ignore lint/security/noDangerouslySetInnerHtml: 넣는 글은 이 파일의 고정 문자열(THEME_INIT)뿐이고, 서버가 그 해시만 허용한다(Content-Security-Policy) */}
        <script dangerouslySetInnerHTML={{ __html: THEME_INIT }} />
      </head>
      <body>{children}</body>
    </html>
  );
}
