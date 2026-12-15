---
name: Rust + TypeScript (Tauri 데스크톱)
description: Tauri 2 데스크톱 앱. Rust 명령과 React(Vite) 화면, 양쪽 테스트.
harness: tauri
---

## Design stack
- 앱 껍데기: Tauri 2. 백엔드는 `src-tauri/` 의 Rust(edition 2024), 화면은 루트의 React 19 + Vite + TypeScript 6.
- 화면과 Rust 사이는 `#[tauri::command]` 와 `@tauri-apps/api` 의 `invoke` 로만 잇는다. 권한은 `src-tauri/capabilities/` 에 필요한 것만 적는다.
- 서버 상태: TanStack Query v5. 입력 검증: zod.
- 검증: Rust 파일을 쓸 때마다 `cargo check`·`cargo clippy -D warnings`(`--manifest-path src-tauri/Cargo.toml`), TypeScript 파일은 `tsc --noEmit` 과 `biome lint`. 완료 전에 `vitest run --coverage`(80% 이상), `vite build`, `cargo test`.
- 의존성: 샌드박스 이미지에 받아 둔 크레이트와 패키지만 쓴다. `npm install` 은 하지 않는다.
- 샌드박스에서는 창을 띄우거나(`tauri dev`) 설치 파일을 만들지(`tauri build`) 않는다. 설치 파일은 CI(GitHub Actions 의 tauri-action)나 사용자의 PC 에서 만든다.

## Architecture
- 로직은 `src-tauri/src/` 의 순수 Rust 함수로 두고, `#[tauri::command]` 는 그 함수를 부르는 얇은 층으로 둔다. 창 없이 `cargo test` 로 검증할 수 있게 한다.
- 화면 컴포넌트는 `invoke` 를 직접 부르지 않고, 주입받은 함수(또는 한 모듈의 API 래퍼)를 거친다. 테스트에서는 그 함수를 바꿔 끼운다.
- 파일·네트워크 같은 시스템 접근은 Rust 쪽에서만 하고, 화면에는 결과만 넘긴다.
- `tauri.conf.json` 의 `build.frontendDist` 는 `../dist`(vite build 결과). Rust 를 검사하기 전에 `dist/index.html` 이 있어야 한다.

## Coding convention
- Rust: 실패할 수 있는 명령은 `Result<T, String>`(또는 직렬화되는 오류 타입)을 돌려준다. `unwrap`, `expect`, `panic!` 을 쓰지 않는다(테스트는 예외).
- Rust: 명령 이름은 snake_case, 인자는 화면에서 camelCase 로 넘어온다는 점을 지킨다.
- TypeScript: `any` 를 쓰지 않는다. `invoke` 결과는 런타임에 검증한 뒤 타입을 붙인다.
- 화면 상태 네 가지(불러오는 중, 비어 있음, 정상, 오류)를 모두 그린다.
- 비밀값과 서명 키는 저장소에 두지 않는다. 업데이트 서명 키는 CI 시크릿으로만 쓴다.
- 테스트: Rust 로직은 단위 테스트, 화면은 Testing Library 로 사용자가 보는 결과를 검증한다.
