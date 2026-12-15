---
name: tauri-desktop
description: Tauri 2 데스크톱 앱(Rust + React/Vite)의 구조와 샌드박스 이미지에서 검사·테스트하는 법
stack: tauri
---
# Tauri 데스크톱 앱

- 구조: 루트는 React + Vite 화면(`index.html`, `src/`, `vite.config.ts`, `package.json`), `src-tauri/` 는 Rust(`Cargo.toml`, `build.rs`, `tauri.conf.json`, `capabilities/default.json`, `icons/icon.png`, `src/lib.rs`, `src/main.rs`).
- 로직은 순수 Rust 함수로 두고 `#[tauri::command]` 는 그 함수를 부르는 얇은 층으로 둔다. `cargo test` 는 창 없이 그 함수를 검증한다.
- 화면은 `invoke` 를 직접 부르지 않고 주입받은 함수를 거친다(`App({ greet = (name) => invoke('greet', { name }) })`). 테스트에서는 가짜 함수를 넘긴다.

## 샌드박스 이미지(nexusforge/tauri:1)에서

- 네트워크가 없다. 받아 둔 크레이트(tauri 2.13, tauri-build 2.8, tauri-plugin-opener 2, serde, serde_json, anyhow, thiserror, tokio)와 npm 패키지만 쓴다. `npm install` 하지 않는다.
- Rust 명령에는 항상 `--manifest-path src-tauri/Cargo.toml` 을 붙인다.
- `tauri.conf.json` 의 `build.frontendDist` 는 `"../dist"`. Rust 를 검사하기 전에 `vite build` 로 `dist/` 를 만들어 둔다(없으면 `generate_context!` 가 실패한다).
- `icons/icon.png` 가 있어야 컴파일된다(RGBA PNG). `bundle.active` 는 `false` 로 두고, 설치 파일은 CI 에서 만든다.
- `tauri dev`, `tauri build` 는 샌드박스에서 막혀 있다. 창을 띄워 보는 일과 설치 파일 만들기는 사용자의 PC 나 CI(GitHub Actions `tauri-apps/tauri-action`)에서 한다. 출시가 목표면 `.github/workflows/` 에 워크플로를 쓰고 사람이 할 일을 문서로 남긴다.
- 첫 `cargo check` 는 Tauri 와 webkit 바인딩을 컴파일해 몇 분 걸린다. `src-tauri/target/` 은 빌드 캐시라 작업 결과에 들어가지 않는다.

`src-tauri/Cargo.toml` 의 핵심:
```toml
[lib]
name = "app_lib"
crate-type = ["staticlib", "cdylib", "rlib"]

[build-dependencies]
tauri-build = { version = "2.8", features = [] }

[dependencies]
serde = { version = "1", features = ["derive"] }
serde_json = "1"
tauri = { version = "2.13", features = [] }
tauri-plugin-opener = "2"
```
`src-tauri/build.rs`: `fn main() { tauri_build::build() }`
`src-tauri/src/main.rs`: `fn main() { app_lib::run() }`
`capabilities/default.json`: `{ "identifier": "default", "windows": ["main"], "permissions": ["core:default", "opener:default"] }`

`vite.config.ts`(Vitest 설정을 함께 둔다):
```ts
import react from '@vitejs/plugin-react';
import { defineConfig } from 'vitest/config';

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  test: {
    environment: 'jsdom',
    globals: true,
    setupFiles: ['./src/setup.ts'],
    coverage: { reporter: ['text'], include: ['src/**'], exclude: ['src/main.tsx', 'src/setup.ts'] },
  },
});
```
