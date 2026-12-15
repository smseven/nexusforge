---
name: nextjs-app-router
description: Next.js App Router·React 화면, TanStack Query, orval, Vitest 를 샌드박스 이미지에서 쓰는 규칙과 바로 쓸 설정
stack: typescript
---
# Next.js App Router · React

- 기본은 서버 컴포넌트. 상태나 이벤트가 필요한 잎 컴포넌트만 `'use client'`.
- 데이터는 서버에서 읽고, 클라이언트로는 필요한 필드만 넘긴다. 클라이언트에서 서버 상태를 다룰 때는 TanStack Query 를 쓴다.
- 수정 후 `tsc --noEmit -p .` 통과가 완료 기준이다.

## 샌드박스 이미지(nexusforge/nextjs:1)에서

- 패키지는 이미지의 `/node_modules` 에 있다. 작업 폴더에 `node_modules` 를 만들거나 `npm install` 하지 않는다. `package.json` 에는 `scripts` 만 있으면 된다.
- 명령은 그대로 부른다: `vitest run --coverage`, `tsc --noEmit -p .`, `biome lint <파일>`, `orval`, `npm run build`.
- `next build` 는 샌드박스에서 자동으로 webpack 으로 돈다(Turbopack 은 프로젝트 폴더 밖의 패키지를 읽지 않는다). `next.config` 에 Turbopack 전용 설정을 넣지 않는다.
- 처음 만들 때 필요한 파일: `package.json`(scripts: `"build": "next build"`, `"test": "vitest run"`), `tsconfig.json`, `vitest.config.ts`, `vitest.setup.ts`, `app/layout.tsx`, `app/page.tsx`.

`tsconfig.json`:
```json
{
  "compilerOptions": {
    "target": "ES2022", "lib": ["dom", "dom.iterable", "esnext"], "strict": true, "noEmit": true,
    "module": "esnext", "moduleResolution": "bundler", "jsx": "react-jsx", "esModuleInterop": true,
    "skipLibCheck": true, "isolatedModules": true,
    "types": ["vitest/globals", "@testing-library/jest-dom"], "plugins": [{ "name": "next" }]
  },
  "include": ["**/*.ts", "**/*.tsx"], "exclude": ["node_modules"]
}
```

`vitest.config.ts`(JSX 변환에 plugin-react 가 필요하다. 커버리지는 로직과 컴포넌트만 센다):
```ts
import react from '@vitejs/plugin-react';
import { defineConfig } from 'vitest/config';

export default defineConfig({
  plugins: [react()],
  test: {
    environment: 'jsdom',
    globals: true,
    setupFiles: ['./vitest.setup.ts'],
    coverage: { reporter: ['text'], include: ['components/**', 'lib/**'] },
  },
});
```
`vitest.setup.ts`: `import '@testing-library/jest-dom/vitest';`

## TanStack Query

- `QueryClientProvider` 는 `'use client'` 컴포넌트(`components/Providers.tsx`)에서 `useState(() => new QueryClient())` 로 한 번 만들고 `app/layout.tsx` 에서 감싼다.
- 테스트에서는 테스트마다 `new QueryClient()` 로 감싼다(캐시가 테스트 사이에 새지 않게).

## orval (OpenAPI → 훅·클라이언트·목)

- 명세 파일(`openapi.yaml`)이 작업 폴더에 있을 때만 쓴다. 생성된 파일(`api/generated*.ts`)은 고치지 않고, 명세를 고친 뒤 `orval` 을 다시 돌린다.

`orval.config.ts`:
```ts
import { defineConfig } from 'orval';

export default defineConfig({
  api: {
    input: './openapi.yaml',
    output: { target: './api/generated.ts', client: 'react-query', httpClient: 'axios', mock: true },
  },
});
```
- 만들어지는 것: `api/generated.ts`(`useListTodos` 같은 훅, `getListTodosQueryKey`), `api/generated.msw.ts`(`getXxxMock()` 이 MSW 핸들러 배열), `api/generated.faker.ts`.
- 응답 데이터는 axios 응답이라 `data.data` 로 꺼낸다.
- 테스트: `import { setupServer } from 'msw/node'`, `const server = setupServer(...getXxxMock()); beforeAll(() => server.listen()); afterAll(() => server.close());`
