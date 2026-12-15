import type { ReactNode } from 'react';

import { Providers } from '../components/Providers';

export const metadata = { title: 'Warmup' };

export default function RootLayout({ children }: { children: ReactNode }) {
  return (
    <html lang="ko">
      <body>
        <Providers>{children}</Providers>
      </body>
    </html>
  );
}
