# NexusForge

대화창으로 지시하면 AI 엔진이 격리된 작업 폴더에서 개발하고, 그 모든 행동을 하네스가 검증하는 개발 에이전트 도구.
"에이전트 = 모델 + 하네스" 를 눈으로 볼 수 있게 만든 Studio(웹·데스크톱)와 Rust 엔진으로 이루어져 있다.

두 가지 모드가 있다.

- **대화형 개발**: 구독 계정으로 로그인된 AI 엔진 CLI(Claude Code, Codex 등)를 골라 대화로 지시한다. 실제 AI 가 일한다.
- **SOP 실행**: AI 엔진을 선택하면 역할별 실제 에이전트가 산출물을 인수인계하며 설계 승인 → 구현 → 검증까지 진행한다. 대본 기반 시뮬레이션도 별도로 선택할 수 있다.

두 모드 모두 빈 폴더에서 새로 만들 수도 있고, 이 PC 의 기존 git 저장소를 작업 대상으로 지정할 수도 있다. 기존 저장소에서 한 작업은 사람이 변경 내용을 확인한 뒤 별도 브랜치에 커밋된다([기존 저장소에서 일하기](docs/repository.md)).

기준 문서: [docs/PRD.md](docs/PRD.md)

## 구성

| 경로 | 내용 |
| --- | --- |
| `crates/nexus-core` | Rust 코어. 대화형 에이전트 루프, AI 엔진 어댑터, SOP 오케스트레이터, 하네스(가드레일·훅·완료 조건·체크포인트), 기존 저장소 연결, 스킬 레지스트리, 하네스 생성기 |
| `crates/nexus-server` | API 서버. Studio 정적 파일과 실행 API(SSE)를 한 포트로 제공. `remote.toml` 로 켜면 팀원용 공개 포트(MCP, OAuth, 승인·올리기 페이지)를 하나 더 연다 |
| `crates/authgate` | 계정·TOTP·OAuth 2.1 인증 서버 크레이트. NexusForge 에 의존하지 않아 다른 axum 앱에도 붙는다([crates/authgate/README.md](crates/authgate/README.md)) |
| `desktop/src-tauri` | Tauri 데스크톱 앱. 같은 서버를 앱 안에서 띄운다 |
| `studio` | Next.js Studio. 정적 빌드(`studio/out`)를 서버와 데스크톱 앱이 서빙 |
| `sops/*.yaml` | SOP 정의(역할, 단계, 인수인계). `*.sim.yaml` 은 시뮬레이션 에이전트 대본 |
| `scripts/*.mjs` | 실제 엔진·브라우저 인수 검증 스크립트 |
| `skills/*/SKILL.md` | 동적으로 로드되는 스킬. 옆의 `references/` 에 규칙 전문 같은 긴 정본 문서를 두면 에이전트가 필요할 때만 읽는다 |
| `templates/harness/*.toml` | 하네스 생성기가 쓰는 스택 프리셋 |
| `templates/images/<id>/` | 스택별 샌드박스 이미지 정의(`image.toml`, `Dockerfile`, 미리 받아 둘 패키지 목록). Studio 에서 "이미지 만들기"로 만든다 |
| `templates/brief/{industry,architecture,language}/*.md` | 프로젝트 설정 화면이 쓰는 PRD·스택·아키텍처·코딩 규칙 초안 템플릿 |
| `harness.toml` | 이 프로젝트에 적용되는 하네스 설정 |
| `engines.toml` | AI 엔진 어댑터 목록(구독 계정으로 로그인된 CLI 호출 방법) |
| `remote.toml.example` | 원격 접속 설정 예시. `NEXUS_ROOT` 에 `remote.toml` 로 복사해 쓴다([원격 접속](docs/remote-access.md)) |

## 실행

필요한 것: Rust(stable), Node.js 24 이상. 대화형 개발과 실제 AI SOP 실행에는 로그인된 AI 엔진 CLI 가 하나 이상 필요하다(`claude` 또는 `codex`). 기본 하네스(`harness.toml`)는 Docker 샌드박스를 쓰므로 Docker Desktop 과 `node:24-alpine` 이미지도 필요하다.

```sh
# 1. Studio 정적 빌드
cd studio && npm install && npm run build && cd ..

# 2-a. 웹: http://127.0.0.1:4777
cargo run -p nexus-server

# 2-b. 데스크톱 앱
cargo run -p nexusforge-desktop

# 2-c. 화면 없이: SOP 목록, 엔진 점검, SOP 실행 (docs/cli.md)
cargo run -p nexus-server -- sops
```

Studio 를 고치면서 볼 때는 서버를 띄운 채 `cd studio && npm run dev` (http://localhost:3000).

데스크톱 앱은 시작하지 못하면(데이터 폴더, 로컬 포트, 창) 이유를 대화 상자로 보여 준 뒤 끝난다. 앱 안의 서버가 멈춰도 알리고 끝난다. 예상하지 못한 오류(panic)는 앱 데이터 폴더의 `desktop-errors.log` 에 남는다. 창을 닫으면 정리하는 동안(진행 중인 작업을 멈춤으로 저장, 컨테이너 정리) 창에 끝내는 중이라고 보여 주고, 40초 안에 끝나지 않으면 그 사실을 알린 뒤 끝난다.

환경 변수:

| 이름 | 기본값 | 내용 |
| --- | --- | --- |
| `PORT` | `4777` | 서버 포트(127.0.0.1 에만 열린다) |
| `NEXUS_ROOT` | 현재 폴더 | `sops/`, `skills/`, `templates/`, `harness.toml`, `engines.toml` 을 읽는 콘텐츠 폴더 |
| `NEXUS_DATA` | `<NEXUS_ROOT>/.nexus` | 실행 기록·작업 폴더·메모리·제안 저장 폴더 |
| `NEXUS_STUDIO` | `<NEXUS_ROOT>/studio/out` | 서빙할 Studio 정적 빌드 |
| `NEXUS_PACE_MS` | `650` | SOP 단계 이벤트 사이 간격(눈으로 따라가기 위한 지연). 테스트에서는 `0` |

Claude Code 안에서 서버를 띄워 `claude` 엔진을 쓸 때는 `CLAUDECODE` 환경 변수를 지우고 띄운다(`env -u CLAUDECODE cargo run -p nexus-server`).

## 문서

상세 설명은 `docs/` 에 있다.

| 문서 | 내용 |
| --- | --- |
| [명령줄(CLI)](docs/cli.md) | 화면 없이 터미널에서 SOP 실행, 엔진 점검, 원격 계정 관리. |
| [검증](docs/verification.md) | 자동 테스트와, 실제 AI 엔진·브라우저로 돌리는 검증 스크립트. |
| [로컬 API](docs/api.md) | Studio 가 쓰는 로컬 API 의 경로와 요청·응답. |
| [Studio 화면](docs/studio.md) | 화면을 쓸 때 알아 둘 것, 프로젝트 설정(브리프), 미리보기. |
| [대화형 개발](docs/chat.md) | 대화 루프가 동작하는 방식, 자료 붙이기, 참조 문서 폴더. |
| [기존 저장소에서 일하기](docs/repository.md) | 기존 git 저장소를 연결해 일하고, 변경을 확인해 결과 브랜치에 커밋하기. |
| [SOP 실행](docs/sop.md) | SOP 실행, 리뷰 게이트와 읽기 전용 역할, 모바일 앱, 스킬·메모리·개선 제안, 파일로 확장하는 법. |
| [Docker 샌드박스](docs/sandbox.md) | 명령을 실행하는 컨테이너와 스택별 이미지. |
| [원격 접속](docs/remote-access.md) | 팀원이 MCP 클라이언트로 이 PC 의 NexusForge 를 쓰게 하는 창구(MCP + OAuth 2.1). |
| [지금 동작하는 것과 아닌 것](docs/status.md) | 실제로 확인한 범위, 알려진 한계, 다음에 만들 만한 것. |
| [PRD](docs/PRD.md) | 기준 문서: 무엇을 왜 만드는지 |
| [원격 접속 후속 과제](docs/remote-mcp-followups.md) | 원격 접속에서 알고도 남긴 일과 켜기 전 확인할 것 |
| [AGENTS.md](AGENTS.md) | 이 저장소에서 일하는 규칙과, 바꾼 것에 따라 돌릴 검증 |
