# Docker 샌드박스

[README](../README.md) 에서 옮겨 온 상세 설명이다.

`harness.toml` 의 `[sandbox] runtime = "docker"` (기본값)이면 에이전트가 실행하는 명령과 검증 훅이 모두 컨테이너 안에서 돈다.

- 작업 폴더만 `/workspace` 로 마운트한다. PC 의 다른 파일은 컨테이너에서 보이지 않는다.
- 네트워크는 차단(`network = "none"`), 루트 파일시스템은 읽기 전용, 권한은 모두 제거(`--cap-drop ALL`), 메모리·CPU·프로세스 수를 제한한다.
- 제한 시간을 넘기면 컨테이너를 종료한다.
- Docker 가 꺼져 있거나 이미지가 없으면 호스트 실행으로 넘어가지 않고 실패한다. Studio 상단에 상태가 표시되고, 이미지가 없으면 그 자리에서 받거나(공개 이미지) 만든다(스택 이미지).
- 필요한 것: Docker Desktop 실행, 이미지 `node:24-alpine` (`docker pull node:24-alpine`).

### 스택별 샌드박스 이미지

컨테이너에 네트워크가 없어 안에서 패키지를 받을 수 없으므로, 스택마다 도구와 자주 쓰는 의존성을 미리 받아 둔 이미지를 `templates/images/<id>/` 에 정의해 두었다. 하네스 프리셋을 고르면 그 이미지를 쓰고, 이미지가 이 PC 에 없으면 Studio 상단의 "이미지 만들기"로 만든다.

| 정의 | 이미지 | 들어 있는 것 | 완료 검사 |
| --- | --- | --- | --- |
| `rust` | `nexusforge/rust:1` | Rust 안정 버전, clippy, rustfmt, cargo-llvm-cov. axum 0.8, tokio, serde, clap, tracing, uuid, chrono, rusqlite 등(vendor) | `cargo llvm-cov` 줄 커버리지 80% |
| `go` | `nexusforge/go:1` | Go 1.27. chi, gin, testify, uuid, cobra, yaml.v3, go-cmp, x/sync, pgx, modernc sqlite(모듈 캐시를 모듈 프록시로) | `go test -coverprofile` 문장 커버리지 80% |
| `spring-boot` | `nexusforge/spring-boot:1` | JDK 21, Gradle 9.9.3, Spring Boot 4.1.3 플러그인과 스타터(webmvc, validation, data-jpa, actuator, h2, test), JaCoCo(Gradle 읽기 전용 의존성 캐시) | JaCoCo 줄 커버리지 70% |
| `nextjs` | `nexusforge/nextjs:1` | Node.js 24, Next.js 16, React 19, TypeScript 6, TanStack Query 5, orval 8, axios, zod, MSW, faker, Vitest 5, Testing Library, Biome(루트의 `/node_modules`) | Vitest 커버리지 80%와 `npm run build` |
| `tauri` | `nexusforge/tauri:1` | Rust + Tauri 2(webkit2gtk 등 리눅스 시스템 라이브러리), Node.js 24, React 19, Vite, Vitest, TanStack Query | Vitest 커버리지 80%, `vite build`, `cargo test` |

- **만들기**: 사람이 Studio 에서 누를 때만 하네스가 `docker build` 를 실행한다. 빌드할 때만 네트워크로 기반 이미지와 패키지를 받고, 몇 분(Tauri 는 10분 이상) 걸린다. 에이전트는 이미지를 만들거나 바꿀 수 없다.
  - 정의 파일 내용의 해시를 이미지 라벨(`nexusforge.definition`)에 남긴다. 정의를 고치면 Studio 가 다시 만들기를 권한다. 이미지 태그(`:1`)는 정의를 크게 바꿀 때 올린다.
  - 이미지를 만들 때 받아 둔 패키지만으로 빌드·테스트가 되는지 확인하는 작은 앱(`warmup/`)을 함께 돌린다. 실패하면 이미지가 만들어지지 않는다.
- **에이전트에게 알리는 것**: 프리셋의 `sandbox.packages` 에 받아 둔 패키지와 버전을 적어 두면 프롬프트에 실린다. 받아 두지 않은 패키지를 쓰면 빌드가 분명한 오류로 실패한다. 스택 스킬(`rust-service`, `go-service`, `spring-boot-ddd`, `nextjs-app-router`, `tauri-desktop`)에 그 이미지에서 바로 통과하는 설정 예시가 있다.
- **빌드 캐시**: 컨테이너는 명령마다 새로 뜨므로, 도구의 캐시(`target/`, Go 빌드 캐시, Gradle 사용자 폴더, `.next/` 등)는 작업 폴더 안에 둬야 다음 명령에서 빠르다. 이 폴더에는 Cache Directory Tagging 규약의 `CACHEDIR.TAG` 가 붙고(cargo 는 스스로, 나머지는 이미지의 시작 스크립트가), 하네스는 이 표시가 있는 폴더를 파일 목록, 체크포인트, 저장소 변경과 커밋에서 뺀다. `.gitignore` 에 없어도 커밋되지 않는다.
- **도구별 차이**: 샌드박스에서 `next build`·`next dev` 는 webpack 으로 돈다(Turbopack 은 프로젝트 폴더 밖의 `/node_modules` 를 읽지 않는다). Spring 은 Gradle 래퍼(`gradlew`) 대신 `gradle` 명령을 쓴다. Go 는 CGO 를 끈다(`go test -race` 불가). Tauri 는 창을 띄우거나(`tauri dev`) 설치 파일을 만들지(`tauri build`) 않는다.
- **새 스택 이미지 추가**: `templates/images/<id>/` 에 `image.toml`(name, description, tag), `Dockerfile`, 받아 둘 목록과 확인용 앱을 두고, 하네스 프리셋의 `image` 를 그 `tag` 로 적는다. 빌드 컨텍스트는 `templates/images` 이고 공용 시작 스크립트는 `common/nexus-entry` 다.

남은 한계:

- 네트워크가 차단돼 있어 컨테이너 안에서 패키지를 설치할 수 없다. 스택 이미지에 받아 둔 패키지 밖의 것이 필요하면 이미지 정의의 받아 둘 목록을 고쳐 다시 만들어야 한다.
- Windows 의 Docker Desktop 에서는 작업 폴더(바인드 마운트) 입출력이 느리다. Rust·Tauri·Gradle 의 첫 빌드는 받아 둔 의존성까지 컴파일해 몇 분 걸린다(그래서 이 프리셋들은 명령 제한 시간이 5~15분이다).
- 파일 읽기·쓰기는 컨테이너가 아니라 하네스가 경로 검사 후 호스트에서 수행한다(작업 폴더 안으로 제한). 경로 중간이나 끝에 링크(심볼릭 링크, 정션)가 있으면 읽지도 쓰지도 않는다. 컨테이너 안의 명령이 작업 폴더 밖을 가리키는 링크를 만들 수 있기 때문이다. 기존 저장소에 추적된 심볼릭 링크는 링크가 아닌 일반 파일로 꺼낸다(`core.symlinks=false`).
- `image`·`network` 가 `-` 로 시작하거나(옵션으로 읽힘) `network` 가 `host`·`container:…` 이면 명령을 실행하지 않는다.
- Claude 엔진은 도구가 꺼져 있어 스스로 파일을 읽거나 쓸 수 없다. Codex 엔진은 읽기 전용 샌드박스라 쓰지는 못하지만 PC 의 파일을 읽을 수는 있다.
- **컨테이너 다시 쓰기**: 실행(대화)마다 컨테이너 하나를 띄워 두고 명령마다 `docker exec` 로 다시 쓴다. 명령당 지연이 1초 안팎에서 0.2초 안팎으로 준다. 격리 옵션은 명령마다 띄울 때와 같다.
  - 명령이 끝날 때마다 남은 프로세스를 모두 끝내고(`kill -9 -1`) `/tmp`·`/dev/shm` 을 비운다. 명령이 백그라운드 프로세스를 남겨 검증이 끝난 뒤에 파일을 바꾸지 못하게 한다. 정리하지 못한 컨테이너는 다시 쓰지 않는다.
  - SOP 실행이 끝나거나 멈추면, 실행을 지우면, 서버를 끄면(Ctrl+C, 데스크톱 앱 종료) 정리한다. 서버가 정리하지 못하고 꺼져도 컨테이너는 마지막 명령 뒤 10분(명령 제한 시간이 길면 그보다 길게)이 지나면 스스로 끝난다.
  - 하네스가 바뀌거나, 제한 시간을 넘겼거나, 밖에서 사라진 컨테이너는 새로 띄운다. `sandbox.reuse_container = false` 로 명령마다 새로 띄우게 할 수 있다.
- `runtime = "host"` 로 바꾸면 격리 없이 이 PC 에서 직접 실행된다.
