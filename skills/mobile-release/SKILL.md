---
name: mobile-release
description: 앱스토어·플레이스토어 출시 패키지와 빌드·제출 파이프라인을 준비하는 규칙
stack: typescript
---
# 모바일 출시 준비

에이전트는 빌드·서명·제출을 직접 하지 않는다. 사용자가 자기 계정으로 버튼 몇 번만 누르면 출시되도록 모든 것을 준비한다.

- 한 번의 답에는 파일을 최대 3개, 합쳐서 200줄 이내로 쓰고 `done: false` 로 이어 간다. 엔진은 답 하나를 3분 안에 끝내야 하며, 한꺼번에 많이 쓰면 시간 초과로 단계가 실패한다.

## 만들 파일
- `eas.json`: `development`(개발용 클라이언트, internal), `preview`(내부 테스트용 APK·Ad Hoc, internal), `production`(스토어용, `autoIncrement: true`) 세 프로필. `submit.production` 에는 값 대신 사용자가 채울 자리를 문서로 안내한다.
- `.github/workflows/mobile-ci.yml`: PR 과 main 푸시에 `npm ci` → `npm run typecheck` → `npm test`. `v*` 태그를 푸시하면 `expo/expo-github-action` 으로 `eas build --platform all --profile production --non-interactive --auto-submit`. 인증은 저장소 시크릿 `EXPO_TOKEN` 만 쓴다. 워크플로우에 비밀값을 적지 않는다.
- `store/metadata.json`: 플랫폼별 앱 이름(30자 이내), 부제(iOS 30자), 짧은 설명(Android 80자), 전체 설명(4000자 이내), 키워드(iOS 100자), 카테고리, 연령 등급 설문 답, 지원 URL·개인정보처리방침 URL 자리, 한국어·영어.
- `store/screenshots.md`: 찍어야 할 스크린샷 목록(화면, 상태, 기기 크기: iPhone 6.9", 6.5", Android 휴대폰)과 각 장의 설명 문구.
- `docs/privacy.md`: 개인정보처리방침 초안, App Store 개인정보 라벨과 Google Play 데이터 보안 설문 답(수집 항목, 목적, 제3자 공유, 암호화, 삭제 방법).
- `docs/release.md`: 사람이 따라 할 출시 가이드. 아래 형식을 지킨다.
- `release.test.ts`: 출시 준비 상태를 확인하는 테스트. `app.json` 의 이름·버전·번들 id·권한 문구, `eas.json` 의 세 프로필, `store/metadata.json` 의 글자 수 제한과 필수 항목을 검사한다. JSON 은 `node:fs` 로 읽는다.

## 출시 가이드(`docs/release.md`) 형식
1. **한 번만 하는 준비**: 필요한 계정(Expo, Apple Developer 연 $99, Google Play Console 1회 $25), 각 계정에서 할 일, 바꿔야 할 값(번들 id 등)을 체크리스트로.
2. **내 폰에서 먼저 보기**: `npm install` → `npx expo start` → Expo Go 로 QR 스캔. 3단계 이내.
3. **테스트 빌드 나눠 주기**: `npx eas build --profile preview` 와 TestFlight·내부 테스트 트랙 안내.
4. **출시**: 버전 올리기 → `git tag v<버전> && git push --tags` → CI 가 빌드·제출 → 스토어 콘솔에서 심사 제출. 각 단계에 무엇을 확인하면 되는지 적는다.
5. **문제가 생기면**: 자주 나는 오류(서명, 번들 id 중복, 권한 문구 누락으로 인한 심사 거절)와 해결 방법.
- 명령은 복사해 바로 쓸 수 있게 코드 블록으로 쓴다. 사용자가 직접 바꿔야 하는 값은 `<꺾쇠>` 로 표시하고 맨 위 체크리스트에 모은다.

## 버전
- `app.json` 의 `version` 은 사용자에게 보이는 버전(1.0.0), 빌드 번호는 EAS `autoIncrement` 에 맡긴다.
