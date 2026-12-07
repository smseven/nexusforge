---
name: rust-service
description: Rust 서비스와 코어 엔진 작성 규칙
stack: rust
---
# Rust 서비스

- 오류는 `Result` 로 올리고 라이브러리 코드에서 `unwrap` 하지 않는다.
- `unsafe` 는 쓰지 않는다. 필요하면 이유를 주석으로 남기고 범위를 최소화한다.
- `cargo check` 와 `cargo clippy` 경고 0 이 완료 기준이다.
