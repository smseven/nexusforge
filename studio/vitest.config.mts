import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vitest/config';

// 화면 상태 계산처럼 브라우저 없이 도는 순수 함수의 단위 시험. 화면 자체는 scripts/verify-*.mjs 가 브라우저로 확인한다.
export default defineConfig({
  resolve: { alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) } },
  test: { include: ['src/**/*.test.ts'], environment: 'node' },
});
