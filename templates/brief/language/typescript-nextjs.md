---
name: TypeScript (React · Next.js)
description: Next.js App Router(또는 Vite React), 엄격한 타입 검사, TanStack Query, orval, Biome, Vitest.
harness: typescript-nextjs
---

## Design stack
- 언어: TypeScript 6(`strict`). 프레임워크: Next.js 16 App Router 와 React 19. 화면만 있는 앱이면 Vite + React.
- 서버 상태: TanStack Query v5. API 클라이언트: OpenAPI 명세가 있으면 orval 로 react-query 훅과 axios 클라이언트를 생성하고, 생성된 파일은 고치지 않는다.
- 입력 검증: zod. API 목: orval 이 만든 MSW 핸들러(faker).
- 린트: Biome(`biome lint`). 테스트: Vitest + jsdom + Testing Library. 완료 전에 `vitest run --coverage`(80% 이상)와 `npm run build`.
- 검증: 파일을 쓸 때마다 `tsc --noEmit -p .` 와 `biome lint`.
- 의존성: 샌드박스 이미지의 패키지를 쓴다. 작업 폴더에 `node_modules` 가 없어도 되고, `npm install` 은 하지 않는다.

## Coding convention
- `any` 를 쓰지 않는다. 모르는 값은 `unknown` 으로 받고 좁힌다. 타입 단언(`as`)은 경계에서만, 이유를 주석으로 남기고 쓴다.
- 외부에서 들어온 값(요청 본문, 쿼리, 저장소에서 읽은 값)은 런타임에 검증한 뒤 타입을 붙인다.
- 컴포넌트는 서버 컴포넌트를 기본으로 하고, 상태나 이벤트가 필요한 것만 `'use client'` 로 만든다.
- 서버 데이터를 클라이언트에서 다룰 때는 TanStack Query 를 쓰고, `useEffect` 로 직접 가져오지 않는다. 쿼리 키는 한곳(생성된 `get...QueryKey` 등)에서 만든다.
- 데이터 변경은 서버(라우트 핸들러나 서버 액션)나 mutation 으로 하고, 성공하면 관련 쿼리를 무효화한다.
- 이름: 컴포넌트와 타입은 PascalCase, 함수와 변수는 camelCase. 컴포넌트 파일은 PascalCase, 그 밖은 kebab-case.
- 순환 참조를 만들지 않는다. 훅은 조건문이나 반복문 안에서 부르지 않는다.
- 화면 상태 네 가지(불러오는 중, 비어 있음, 정상, 오류)를 모두 그린다.
- 접근성: 클릭할 수 있는 것은 `button` 이나 `a` 로 만들고, 입력에는 레이블을 붙인다.
- 테스트: 도메인 로직은 단위 테스트, 컴포넌트는 사용자가 보는 결과로 검증한다. API 는 MSW 로 흉내 낸다. 구현 세부(내부 상태)를 검사하지 않는다.
- 비밀값은 서버 쪽 환경 변수에서만 읽는다. `NEXT_PUBLIC_` 에 비밀값을 넣지 않는다.
