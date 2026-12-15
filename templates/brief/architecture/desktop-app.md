---
name: 데스크톱 앱 (Windows · macOS · Linux, Tauri)
description: 한 코드로 세 운영체제에 설치하는 데스크톱 앱. 화면은 웹 기술, 시스템 접근은 Rust.
---

## Design stack
- 대상: Windows, macOS, Linux 데스크톱. 앱 껍데기는 Tauri 2(설치 파일이 작고 운영체제의 웹뷰를 쓴다).
- 데이터는 기기에 먼저 저장한다. 서버가 필요하면 API 계약을 정하고 Rust 쪽 클라이언트 뒤에 둔다.
- 설치 파일(msi, dmg, AppImage)과 코드 서명은 CI 와 사람의 계정에서 만든다. 자동 업데이트를 쓰면 서명 키는 CI 시크릿으로만 쓴다.

## Architecture

### 구성
- 루트: 화면(React + Vite). `src/` 에 컴포넌트와 화면 상태, `src/api/` 에 Rust 명령을 부르는 얇은 래퍼(`invoke`)를 둔다.
- `src-tauri/src/`: Rust. 규칙과 계산, 파일·네트워크 같은 시스템 접근은 순수 함수와 모듈로 두고, `#[tauri::command]` 는 그것을 부르는 얇은 층이다.
- `src-tauri/capabilities/`: 창이 쓸 수 있는 권한. 필요한 것만 적는다.
- `docs/`: 설계 문서와 출시 가이드(설치 파일 만들기, 서명, 배포).

### 원칙
- 화면은 운영체제에 직접 접근하지 않는다. 필요한 일은 Rust 명령으로 만들고, 명령의 입력은 Rust 에서 검증한다.
- 화면과 Rust 의 경계(명령 이름, 인자, 결과 타입)를 한 문서에 적고, 양쪽 테스트가 그 계약을 지킨다.
- Rust 로직은 창 없이 `cargo test` 로, 화면은 `invoke` 래퍼를 바꿔 끼워 Testing Library 로 검증한다.
- 모든 화면에 로딩·비어 있음·오류 상태를 그린다. 창 크기를 줄여도 레이아웃이 깨지지 않는다.
- 비밀값을 앱에 넣지 않는다. 사용자 비밀값은 운영체제의 보안 저장소에 둔다.
