# NexusForge 샌드박스 이미지: Tauri 데스크톱 앱 (Rust + React/Vite)
# 빌드할 때만 네트워크를 쓴다. Rust 크레이트는 vendor 로, npm 패키지는 루트의 /node_modules 로 받아 둔다.
# 설치 파일 묶기(tauri build 의 bundle)는 네트워크로 도구를 받으므로 샌드박스에서는 하지 않고, 사용자의 PC·CI 에서 한다.
FROM node:24-trixie-slim AS node

FROM rust:1-slim

# Tauri 2 를 리눅스에서 컴파일하는 데 필요한 시스템 라이브러리
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      build-essential pkg-config file libwebkit2gtk-4.1-dev libxdo-dev libssl-dev \
      libayatana-appindicator3-dev librsvg2-dev \
 && rm -rf /var/lib/apt/lists/* \
 && rustup component add clippy rustfmt

COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
 && ln -s ../lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx

ENV PATH=/node_modules/.bin:$PATH

# 프론트 패키지
WORKDIR /opt/web
COPY tauri/package.json ./
RUN npm install --no-audit --no-fund \
 && mv node_modules /node_modules \
 && rm -rf /root/.npm /opt/web

# Rust 크레이트를 /opt/cargo-vendor 에 받아 두고, crates.io 대신 그 폴더를 쓰게 한다.
# 받아 둔 것만으로 Tauri 앱이 검사·테스트되고 프론트가 테스트·빌드되는지 확인한다.
COPY tauri/warmup /opt/warmup
RUN cd /opt/warmup/src-tauri \
 && cargo vendor --versioned-dirs /opt/cargo-vendor > /dev/null \
 && rm -rf /usr/local/cargo/registry /usr/local/cargo/git \
 && printf '[source.crates-io]\nreplace-with = "vendored-sources"\n\n[source.vendored-sources]\ndirectory = "/opt/cargo-vendor"\n\n[net]\noffline = true\n' > /usr/local/cargo/config.toml \
 && cd /opt/warmup \
 && tsc --noEmit \
 && CI=true vitest run --coverage \
 && vite build \
 && cargo clippy --manifest-path src-tauri/Cargo.toml -- -D warnings \
 && cargo test --manifest-path src-tauri/Cargo.toml \
 && rm -rf /opt/warmup

COPY common/nexus-entry /usr/local/bin/nexus-entry
RUN chmod 0755 /usr/local/bin/nexus-entry

WORKDIR /
# 디버그 정보를 빼면 Tauri 처럼 큰 의존성의 컴파일·링크와 작업 폴더(바인드 마운트) 입출력이 크게 준다.
ENV CARGO_TERM_COLOR=never \
    CARGO_PROFILE_DEV_DEBUG=0 \
    CARGO_PROFILE_TEST_DEBUG=0 \
    CI=true \
    NO_COLOR=1 \
    FORCE_COLOR=0 \
    VITE_CONFIG_NATIVE_IGNORE_WARNING=true \
    NEXUS_MAKE_DIRS="node_modules" \
    NEXUS_CACHE_DIRS="dist coverage node_modules"
ENTRYPOINT ["/usr/local/bin/nexus-entry"]
CMD ["sh"]
