import { defineConfig } from 'orval';

export default defineConfig({
  todo: {
    input: './openapi.yaml',
    output: {
      target: './api/generated.ts',
      client: 'react-query',
      httpClient: 'axios',
      mock: true,
    },
  },
});
