# NexusForge 샌드박스 이미지: Rust
# 빌드할 때만 네트워크를 쓴다. 실행할 때는 네트워크가 없으므로, 쓸 크레이트를 여기서 미리 받아 둔다(vendor).
FROM rust:1-slim

RUN rustup component add clippy rustfmt llvm-tools-preview \
 && cargo install cargo-llvm-cov --version 0.9.4 --locked \
 && rm -rf /usr/local/cargo/registry /usr/local/cargo/git

# 자주 쓰는 크레이트를 /opt/cargo-vendor 에 받아 두고, crates.io 대신 그 폴더를 쓰게 한다.
COPY rust/warmup /opt/warmup
RUN cd /opt/warmup \
 && cargo vendor --versioned-dirs /opt/cargo-vendor > /dev/null \
 && rm -rf /usr/local/cargo/registry /usr/local/cargo/git \
 && printf '[source.crates-io]\nreplace-with = "vendored-sources"\n\n[source.vendored-sources]\ndirectory = "/opt/cargo-vendor"\n\n[net]\noffline = true\n' > /usr/local/cargo/config.toml \
 && cargo clippy --all-targets -- -D warnings \
 && cargo test \
 && cargo llvm-cov --summary-only \
 && rm -rf /opt/warmup

COPY common/nexus-entry /usr/local/bin/nexus-entry
RUN chmod 0755 /usr/local/bin/nexus-entry

# 디버그 정보를 빼면 컴파일·링크와 작업 폴더(바인드 마운트) 입출력이 준다.
ENV CARGO_TERM_COLOR=never \
    CARGO_PROFILE_DEV_DEBUG=0 \
    CARGO_PROFILE_TEST_DEBUG=0 \
    NEXUS_CACHE_DIRS="target"
ENTRYPOINT ["/usr/local/bin/nexus-entry"]
CMD ["sh"]
