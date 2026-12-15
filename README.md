# NexusForge

대화창으로 지시하면 AI 엔진이 격리된 작업 폴더에서 개발하고, 그 모든 행동을 하네스가 검증하는 개발 에이전트 도구.
"에이전트 = 모델 + 하네스" 를 눈으로 볼 수 있게 만든 Studio(웹·데스크톱)와 Rust 엔진으로 이루어져 있다.

두 가지 모드가 있다.

- **대화형 개발**: 구독 계정으로 로그인된 AI 엔진 CLI(Claude Code, Codex 등)를 골라 대화로 지시한다. 실제 AI 가 일한다.
- **SOP 실행**: AI 엔진을 선택하면 역할별 실제 에이전트가 산출물을 인수인계하며 설계 승인 → 구현 → 검증까지 진행한다. 대본 기반 시뮬레이션도 별도로 선택할 수 있다.

두 모드 모두 빈 폴더에서 새로 만들 수도 있고, 이 PC 의 기존 git 저장소를 작업 대상으로 지정할 수도 있다. 기존 저장소에서 한 작업은 사람이 변경 내용을 확인한 뒤 별도 브랜치에 커밋된다([기존 저장소에서 일하기](#기존-저장소에서-일하기)).

기준 문서: [docs/PRD.md](docs/PRD.md)

## 구성

| 경로 | 내용 |
| --- | --- |
| `crates/nexus-core` | Rust 코어. 대화형 에이전트 루프, AI 엔진 어댑터, SOP 오케스트레이터, 하네스(가드레일·훅·완료 조건·체크포인트), 기존 저장소 연결, 스킬 레지스트리, 하네스 생성기 |
| `crates/nexus-server` | API 서버. Studio 정적 파일과 실행 API(SSE)를 한 포트로 제공 |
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

## 실행

필요한 것: Rust(stable), Node.js 24 이상. 대화형 개발과 실제 AI SOP 실행에는 로그인된 AI 엔진 CLI 가 하나 이상 필요하다(`claude` 또는 `codex`). 기본 하네스(`harness.toml`)는 Docker 샌드박스를 쓰므로 Docker Desktop 과 `node:24-alpine` 이미지도 필요하다.

```sh
# 1. Studio 정적 빌드
cd studio && npm install && npm run build && cd ..

# 2-a. 웹: http://127.0.0.1:4777
cargo run -p nexus-server

# 2-b. 데스크톱 앱
cargo run -p nexusforge-desktop
```

Studio 를 고치면서 볼 때는 서버를 띄운 채 `cd studio && npm run dev` (http://localhost:3000).

환경 변수:

| 이름 | 기본값 | 내용 |
| --- | --- | --- |
| `PORT` | `4777` | 서버 포트(127.0.0.1 에만 열린다) |
| `NEXUS_ROOT` | 현재 폴더 | `sops/`, `skills/`, `templates/`, `harness.toml`, `engines.toml` 을 읽는 콘텐츠 폴더 |
| `NEXUS_DATA` | `<NEXUS_ROOT>/.nexus` | 실행 기록·작업 폴더·메모리·제안 저장 폴더 |
| `NEXUS_STUDIO` | `<NEXUS_ROOT>/studio/out` | 서빙할 Studio 정적 빌드 |
| `NEXUS_PACE_MS` | `650` | SOP 단계 이벤트 사이 간격(눈으로 따라가기 위한 지연). 테스트에서는 `0` |

Claude Code 안에서 서버를 띄워 `claude` 엔진을 쓸 때는 `CLAUDECODE` 환경 변수를 지우고 띄운다(`env -u CLAUDECODE cargo run -p nexus-server`).

## 검증

- Rust: `cargo test --workspace`, `cargo clippy --workspace`. Docker 테스트는 Docker 가 꺼져 있으면 `SKIPPED` 를 출력하고 건너뛴다. 서버 경계(누가 API 를 부를 수 있는지, 파일 조회, 이벤트 이어받기)는 `crates/nexus-server/tests/api.rs` 가 확인한다.
- CI: `.github/workflows/ci.yml` 이 푸시와 풀 리퀘스트마다 코어·서버 테스트, clippy, Studio 타입 검사와 빌드를 돌린다(Ubuntu). 실제 엔진과 브라우저를 쓰는 `scripts/verify-*.mjs` 는 구독 계정이 필요해 CI 에서 돌리지 않는다.
- Studio: `cd studio && npx tsc --noEmit && npm run build`
- 실제 엔진 인수 검증(구독 CLI 사용, 시간이 몇 분 걸린다):
  - `node scripts/verify-live.mjs`: 서버를 띄운 뒤 실행한다. `app-delivery` SOP 를 실제 엔진으로 설계 승인과 완료 조건까지 끝까지 돌린다. 대화형 개발 지시 하나와, 승인을 반려하면 구현 전에 멈추는지도 확인한다. 이 검증에서만 쓰는 하네스를 요청에 실어 보내고, 프로젝트의 `harness.toml` 은 바꾸지 않는다. 기본값은 Docker 이고, Docker 를 쓸 수 없는 PC 에서는 `--host` 를 붙여 명시적으로 호스트 실행을 고른다. 결과는 `.nexus/live-verification.json` 에 남는다.
  - `node scripts/verify-generated-app.mjs`: 위 검증이 만든 카운터 앱을 브라우저로 열어 초기값, 클릭, 키보드 조작, 브라우저 오류를 확인한다.
  - `node scripts/verify-studio.mjs`: 빌드된 서버(`target/debug/nexusforge.exe`)를 포트 4778 에 따로 띄워 Studio 화면에서 역할 그래프, 설계 열람, 승인 대기 중 중단·재개, 승인, 완료 시 경과 시간 정지, 실제 대화형 개발을 확인한다. `--host` 로 호스트 실행을 고른다. 스크린샷은 `.nexus/studio-*.png`.
  - `node scripts/verify-repo.mjs`: 포트 4779 에 서버를 따로 띄우고 작은 git 저장소를 만들어, 대화형 개발과 SOP 실행에서 그 저장소를 작업 대상으로 지정한다. 에이전트가 기존 파일을 고친 뒤 변경 탭에서 diff 를 확인하고 커밋해 `nexus/<실행 id>` 브랜치가 생기는지, 원본의 현재 브랜치와 작업 트리가 그대로인지 확인한다. 이어서 시크릿으로 보이는 값이 든 파일이 있으면 확인 표시 전에는 커밋이 막히는지, 지난 실행을 지우면 worktree 는 사라지고 결과 브랜치는 남는지 본다. `--host` 로 호스트 실행을 고른다. 스크린샷은 `.nexus/repo-*.png`.
  - `node scripts/verify-mobile.mjs`: 서버를 띄운 뒤 실행한다. 모바일 앱 원스톱 SOP 를 SOP 권장 하네스로 끝까지 돌린다. 설계·출시 두 번의 승인 전에 산출물을 확인하고, 앱·테스트·`eas.json`·CI·스토어 등록 정보·출시 가이드가 만들어지는지, 에이전트가 빌드·제출·push 를 하지 않았는지 확인한다. `--host` 로 호스트 실행을 고른다. 결과는 `.nexus/mobile-verification.json`. 실제 엔진으로 30분 이상 걸린다.
  - `node scripts/verify-attach.mjs`: 포트 4782 에 서버를 따로 띄워 대화에 자료 붙이기를 확인한다. 파일 고르기·클립보드 붙여 넣기·끌어다 놓기로 이미지, 글 파일, PDF 를 붙이고, 에이전트가 세 자료에서 각각 답하는지, 말풍선의 썸네일이 그려지는지, 다음 지시와 새로 고침 뒤에도 남는지, 받을 수 없는 자료를 거절하는지 본다. `--host` 로 호스트 실행을 고른다.
  - `node scripts/verify-reference.mjs`: 포트 4783 에 서버를 따로 띄워 참조 문서 폴더를 확인한다. 시작 전에 폴더를 확인해 주는지, `항상` 폴더의 규칙을 지시에서 말하지 않아도 따르는지, Word·한글 문서를 `reference` 동작으로 읽고 답하는지, 글만 받는 엔진(Codex)도 한글 문서를 읽는지, AI 엔진 SOP 에는 연결되고 시뮬레이션에는 연결되지 않는지, 저장소와 그 안의 문서 폴더를 함께 골라도 변경이 생기지 않는지 본다.
  - `node scripts/verify-search.mjs`: 포트 4785 에 서버를 따로 띄워 내용 검색 행동을 확인한다. 모듈 60개짜리 저장소에서 어느 파일에 있는지 알려 주지 않은 함수를 고치게 하고, 에이전트가 `search` 로 찾아 그 파일만 고치는지, 파일을 하나씩 훑지 않는지, 보호 경로는 검색되지 않는지, 기록에 질의와 개수만 남는지 본다. 찾기 명령(`grep`)은 허용 목록에 두지 않는다. `--host` 로 호스트 실행을 고른다. 결과는 `.nexus/search-verification.json`.
  - `node scripts/verify-requirements.mjs`: 포트 4786 에 서버를 따로 띄워 요구사항 추적을 확인한다. ID 를 붙인 인수 조건 세 개를 목표로 주고 요구사항 추적을 완료 조건에 넣은 하네스로 SOP 를 돌려, 에이전트가 테스트 이름에 ID 를 넣는지와 완료 게이트가 실제 테스트 출력으로 세 개 모두 "통과 확인"으로 판정하는지 본다. `--host` 로 호스트 실행을 고른다. 결과는 `.nexus/requirements-verification.json`.
- **새 스킬**: `skills/<이름>/SKILL.md` 추가 후 SOP 단계의 `skills` 에 이름을 적는다.
- **새 스택**: `templates/harness/<id>.toml` 추가(의존성이 필요하면 위 "스택별 샌드박스 이미지"의 정의도 추가). 하네스 생성기의 프리셋 목록에 나타난다. 수정 후 훅은 언어(`javascript`, `typescript` 등)별로 적고, JSX 파일은 `jsx`·`tsx` 항목이 있으면 그것을 쓴다(없으면 언어 항목). 의존성 없이 검사할 수 없으면 `tsx = []` 처럼 빈 목록으로 "검사 안 함" 을 명시한다.
