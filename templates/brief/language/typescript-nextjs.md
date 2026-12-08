---
name: TypeScript (Next.js)
description: Next.js App Router 와 엄격한 타입 검사, Biome, Vitest.
harness: typescript-nextjs
---

## Design stack
- 언어: TypeScript(`strict`). 프레임워크: Next.js App Router, React.
- 린트와 포맷: Biome. 테스트: Vitest. 완료 전에 `npx vitest run --coverage`.
- 검증: 파일을 쓸 때마다 `npx tsc --noEmit` 과 `npx biome check`.
- 전제: typescript, biome, vitest 와 의존성이 프로젝트(또는 컨테이너 이미지)에 이미 설치돼 있어야 한다. 샌드박스 안에서는 설치할 수 없다.

## Coding convention
- `any` 를 쓰지 않는다. 모르는 값은 `unknown` 으로 받고 좁힌다. 타입 단언(`as`)은 경계에서만, 이유를 주석으로 남기고 쓴다.
- 외부에서 들어온 값(요청 본문, 쿼리, 저장소에서 읽은 값)은 런타임에 검증한 뒤 타입을 붙인다.
- 컴포넌트는 서버 컴포넌트를 기본으로 하고, 상태나 이벤트가 필요한 것만 `'use client'` 로 만든다.
- 데이터 변경은 서버(라우트 핸들러나 서버 액션)에서 하고, 클라이언트 입력을 그대로 믿지 않는다.
- 이름: 컴포넌트와 타입은 PascalCase, 함수와 변수는 camelCase. 컴포넌트 파일은 PascalCase, 그 밖은 kebab-case.
- 가져오기는 `@/` 별칭으로 절대 경로를 쓴다. 순환 참조를 만들지 않는다.
- 훅은 조건문이나 반복문 안에서 부르지 않는다. 효과에는 정리 함수를 둔다.
- 화면 상태 네 가지(불러오는 중, 비어 있음, 정상, 오류)를 모두 그린다.
- 접근성: 클릭할 수 있는 것은 `button` 이나 `a` 로 만들고, 입력에는 레이블을 붙인다.
- 테스트: 도메인 로직은 단위 테스트, 컴포넌트는 사용자가 보는 결과로 검증한다. 구현 세부(내부 상태)를 검사하지 않는다.
- 비밀값은 서버 쪽 환경 변수에서만 읽는다. `NEXT_PUBLIC_` 에 비밀값을 넣지 않는다.
