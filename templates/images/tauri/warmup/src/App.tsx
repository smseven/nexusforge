import { invoke } from '@tauri-apps/api/core';
import { useState } from 'react';

/** Tauri 명령을 부르는 부분은 주입받아, 창 없이도 테스트한다. */
export function App({ greet = (name: string) => invoke<string>('greet', { name }) }: { greet?: (name: string) => Promise<string> }) {
  const [message, setMessage] = useState('');
  return (
    <main>
      <button type="button" onClick={async () => setMessage(await greet('Tauri'))}>
        인사
      </button>
      <p>{message}</p>
    </main>
  );
}
