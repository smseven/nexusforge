---
name: rust-service
description: Rust 서비스와 코어 엔진 작성 규칙, 샌드박스 이미지에서 크레이트·커버리지를 다루는 법
stack: rust
---
# Rust 서비스

- 오류는 `Result` 로 올리고 라이브러리 코드에서 `unwrap` 하지 않는다.
- `unsafe` 는 쓰지 않는다. 필요하면 이유를 주석으로 남기고 범위를 최소화한다.
- `cargo check` 와 `cargo clippy` 경고 0 이 완료 기준이다.

## 샌드박스 이미지(nexusforge/rust:1)에서

- 네트워크가 없다. 받아 둔 크레이트만 쓴다: axum 0.8, tokio 1, serde 1, serde_json, anyhow, thiserror 2, clap 4, tracing, tracing-subscriber, uuid, chrono, regex, tower 0.5, tower-http 0.7, hyper 1, http-body-util, futures, async-trait, itertools, rand 0.10, rusqlite 0.43(bundled), tempfile.
- `Cargo.toml` 에는 위의 주 버전(`axum = "0.8"`, `thiserror = "2"`)으로 적는다. 다른 주 버전이나 받아 두지 않은 크레이트는 `no matching package` 로 실패한다.
- 기능(feature)도 받아 둔 것 안에서 고른다(예: tokio `full`, uuid `v4`, tower `util`).
- 완료 검사는 `cargo llvm-cov --summary-only` 의 `TOTAL` 줄 커버리지다. `main.rs` 는 얇게 두고 로직은 `lib.rs` 와 모듈로 빼서 테스트한다.
- axum 핸들러는 `tower::ServiceExt::oneshot` 과 `http_body_util::BodyExt` 로 서버를 띄우지 않고 테스트한다.
- `target/` 은 빌드 캐시라 작업 결과에 들어가지 않는다.
