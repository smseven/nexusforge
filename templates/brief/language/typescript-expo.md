---
name: TypeScript (Expo · React Native)
description: Expo 와 expo-router 로 iOS·Android 앱을 만든다. 로직은 Node 로 바로 테스트한다.
harness: expo-react-native
---

## Design stack
- 언어: TypeScript(`strict`). 프레임워크: Expo(React Native), expo-router.
- 저장: 일반 데이터는 `@react-native-async-storage/async-storage` 또는 `expo-sqlite`, 비밀값은 `expo-secure-store`.
- 테스트: 로직(`.ts`)은 `node:test` 로 `node --test`. 완료 전에 커버리지 80%.
- 검증: `.ts` 는 쓸 때마다 Node 내장 TypeScript 파서로 문법 검사. 화면(`.tsx`)의 타입 검사는 CI 의 `npm run typecheck`(`tsc --noEmit`)가 한다.
- 전제: 샌드박스에는 네트워크와 패키지가 없다. `npm install`, `expo start`, 빌드는 사용자의 PC 와 CI 에서 한다.

## Coding convention
- 이름: 변수와 함수는 camelCase, 컴포넌트와 타입은 PascalCase, 상수는 UPPER_SNAKE_CASE. 로직 파일은 kebab-case, 화면 파일은 expo-router 규칙을 따른다.
- 지워도 의미가 같은 타입 문법만 쓴다(`erasableSyntaxOnly`). `enum` 대신 문자열 리터럴 유니온을 쓴다.
- 상대 경로 import 에 `.ts` 확장자를 붙인다. 타입만 가져올 때는 `import type`.
- 로직은 입력을 바꾸지 않고 새 값을 돌려준다. 잘못된 입력은 `TypeError`·`RangeError` 로 알린다.
- 화면 컴포넌트에는 계산을 넣지 않는다. 계산이 생기면 `src/domain` 으로 옮기고 테스트한다.
- 터치 가능한 요소에는 `accessibilityLabel` 과 `accessibilityRole` 을 준다.
- 테스트 파일은 대상 옆에 `<이름>.test.ts`. 테스트 이름은 "무엇을 하면 어떻게 된다"로 쓴다.
- 주석은 왜 그렇게 했는지만 적는다. 비밀값은 코드에 적지 않는다.
