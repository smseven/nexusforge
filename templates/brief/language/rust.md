---
name: Rust
description: cargo check, clippy 경고 0, cargo test.
harness: rust
---

## Design stack
- 언어: Rust stable, 최신 edition. 빌드와 테스트는 cargo.
- 검증: 파일을 쓸 때마다 `cargo check` 와 `cargo clippy -- -D warnings`, 완료 전에 `cargo test`.
- 전제: 필요한 크레이트가 컨테이너 이미지나 vendor 폴더에 이미 있어야 한다. 샌드박스 안에서는 내려받을 수 없다.

## Coding convention
- 이름: 함수·변수·모듈은 snake_case, 타입과 트레이트는 PascalCase, 상수는 UPPER_SNAKE_CASE.
- 실패할 수 있는 함수는 `Result` 를 돌려준다. 라이브러리 코드에서 `unwrap`, `expect`, `panic!` 을 쓰지 않는다(테스트는 예외).
- 오류 타입은 호출하는 쪽이 구분해 처리할 수 있게 열거형으로 정의한다. 문자열 오류로 뭉개지 않는다.
- 소유권을 넘길 필요가 없으면 빌린다(`&str`, `&[T]`). 불필요한 `clone` 을 하지 않는다.
- `unsafe` 를 쓰지 않는다. 꼭 필요하면 지켜야 할 조건을 주석으로 적는다.
- 잘못된 상태를 타입으로 막는다(상태 열거형, newtype). 불리언 인자 여러 개 대신 열거형을 쓴다.
- 공개 항목에는 `///` 문서 주석을 단다. 모듈 첫머리에 `//!` 로 역할을 적는다.
- clippy 경고는 고쳐서 없앤다. `#[allow]` 는 이유를 적고 범위를 좁혀 쓴다.
- 포맷은 `cargo fmt` 기본값을 따른다.
- 테스트: 단위 테스트는 같은 파일의 `#[cfg(test)] mod tests`, 통합 테스트는 `tests/`. 경계 값과 오류 경로를 함께 검증한다.
