---
name: 모바일 앱 (iOS · Android, 오프라인 우선)
description: 한 코드로 iOS 와 Android 를 만드는 앱. 기기에 먼저 저장하고, 서버는 필요할 때만 붙인다.
---

## Design stack
- 대상: iOS 와 Android 휴대폰. 태블릿은 세로 화면이 깨지지 않는 정도만.
- 데이터는 기기에 먼저 저장한다(오프라인 우선). 서버가 필요하면 API 계약을 정하고 동기화 계층 뒤에 둔다.
- 빌드와 스토어 제출은 EAS(Expo Application Services)와 CI 로 하고, 사람이 자기 계정에서 실행한다.

## Architecture

### 구성
- `app/`: 화면. expo-router 파일 기반 라우팅(탭은 `app/(tabs)/`). 화면은 상태를 읽고 사용자 동작을 로직에 넘기기만 한다.
- `src/domain/`: 규칙과 계산만 있는 순수 TypeScript(`.ts`). React·React Native·Expo 를 모른다. 테스트는 여기에 집중한다.
- `src/data/`: 저장소·네트워크 어댑터. 인터페이스를 `src/domain` 에 두고 구현을 여기에 둔다. 저장 형식에는 버전을 둔다.
- `src/ui/`: 버튼, 목록 행, 빈 상태 같은 재사용 컴포넌트.
- `store/`, `docs/`: 스토어 등록 정보와 출시 가이드, 설계 문서.

### 원칙
- 의존 방향은 app → ui, app → domain ← data 한쪽이다. domain 은 다른 계층을 import 하지 않는다.
- 모든 화면에 로딩·비어 있음·오류·오프라인 상태를 그린다.
- 권한은 기능을 처음 쓸 때 이유를 보여 주고 요청한다. 거절해도 나머지 기능은 동작한다.
- 비밀값은 앱에 넣지 않는다. 기기에 저장할 토큰은 보안 저장소(`expo-secure-store`)에 둔다.
