---
name: expo-react-native
description: Expo(React Native) 모바일 앱을 샌드박스에서 검증 가능한 구조로 작성하는 규칙
stack: typescript
---
# Expo · React Native 앱

## 샌드박스에서 알아 둘 것
- 한 번의 답에는 파일을 최대 3개, 합쳐서 200줄 이내로 쓰고 `done: false` 로 이어 간다. 엔진은 답 하나를 3분 안에 끝내야 하며, 한꺼번에 많이 쓰면 시간 초과로 단계가 실패한다.
- 샌드박스에는 네트워크와 `node_modules` 가 없다. `npm install`, `npx expo`, `tsc`, `jest` 는 실행할 수 없다.
- 그래서 로직은 `src/domain/`, `src/data/` 의 `.ts` 파일에 두고 Node 24 로 검사·테스트한다. 화면(`.tsx`)은 얇게 유지한다.
- `.ts` 파일을 쓰면 Node 내장 TypeScript 파서로 문법 검사가 자동 실행된다(`enum` 같은 Node 가 실행할 수 없는 문법도 걸린다). `.tsx` 는 샌드박스에서 검사하지 않고, 사용자의 CI 가 `tsc --noEmit` 으로 검사한다. 그러니 `.tsx` 에 로직을 넣지 않는다.
- 테스트는 `node:test` 와 `node:assert/strict` 로 `<이름>.test.ts` 에 쓰고 `node --test` 로 실행한다. 완료 전에 커버리지 80% 를 확인한다.

## Node 로 실행할 수 있는 TypeScript
- 지워도 의미가 같은 타입 문법만 쓴다(`erasableSyntaxOnly`). `enum`, `namespace`, 생성자 매개변수 속성, `import x = require()` 는 쓰지 않는다. 열거는 문자열 리터럴 유니온과 `as const` 객체로 만든다.
- 상대 경로 import 에 확장자를 붙인다: `import { streak } from './streak.ts'`. 타입만 가져올 때는 `import type`.
- `src/domain`, `src/data` 는 `react`, `react-native`, `expo-*` 를 import 하지 않는다. 저장소·네트워크·시계는 매개변수(인터페이스)로 받아 테스트에서 가짜를 넣는다.

## 프로젝트 구성
- `package.json`: `expo`, `react`, `react-native`, `expo-router`, `typescript`, `@types/react` 를 Expo SDK 가 맞춰 주는 버전 범위로 적는다(`"expo": "~<SDK>.0.0"` 형식). `scripts` 에 `"start": "expo start"`, `"typecheck": "tsc --noEmit"`, `"test": "node --test"` 를 둔다. 설치는 사용자가 한다.
- `tsconfig.json`: `"extends": "expo/tsconfig.base"`, `"strict": true`, `"allowImportingTsExtensions": true`, `"noEmit": true`, `"erasableSyntaxOnly": true`.
- `app.json`: `name`, `slug`, `version`, `orientation`, `icon`, `splash`, `ios.bundleIdentifier`, `android.package`, `android.versionCode`, `ios.buildNumber`, 권한 설명 문구. 번들 id 는 브리프에 없으면 `com.example.<slug>` 로 두고 출시 가이드에 바꿔야 한다고 적는다.
- 화면은 `app/` (expo-router 파일 기반 라우팅), 재사용 컴포넌트는 `src/ui/`.

## 모바일 UX 기준
- 터치 영역은 44×44pt(iOS) / 48×48dp(Android) 이상. 버튼과 아이콘에는 `accessibilityLabel`, 역할에는 `accessibilityRole` 을 준다.
- 글자 크기 조절(Dynamic Type)과 다크 모드에서 깨지지 않게 색과 크기를 고정 픽셀로 박지 않는다. 안전 영역(`SafeAreaView`)을 지킨다.
- 모든 화면에 로딩·비어 있음·오류·오프라인 상태를 그린다. 오류 문구는 사용자가 할 수 있는 다음 행동을 알려 준다.
- 키보드가 입력 칸을 가리지 않게 한다. 되돌릴 수 없는 동작(삭제 등)은 확인을 받거나 되돌리기를 준다.
- 권한(카메라, 위치, 알림 등)은 그 기능을 처음 쓸 때 이유를 먼저 보여 주고 요청한다. 거절해도 앱의 나머지는 동작한다.

## 데이터와 보안
- 기본은 오프라인 우선: 기기에 저장하고, 서버가 있으면 동기화한다. 저장 형식에는 버전을 두고 깨진 값은 기본값으로 복구한다.
- 토큰 같은 비밀값은 `expo-secure-store` 에 둔다. `AsyncStorage` 나 코드, `app.json` 에 넣지 않는다. API 키가 필요하면 `EXPO_PUBLIC_` 환경 변수로 받고, 앱에 들어가면 공개된다는 점을 문서에 적는다.
