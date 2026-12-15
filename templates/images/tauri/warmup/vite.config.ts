import react from '@vitejs/plugin-react';
import { defineConfig } from 'vitest/config';

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  test: {
    environment: 'jsdom',
    globals: true,
    setupFiles: ['./src/setup.ts'],
    coverage: { reporter: ['text'], include: ['src/**'], exclude: ['src/main.tsx', 'src/setup.ts'] },
  },
});
