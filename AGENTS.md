# AGENTS.md

이 저장소에서 일하는 에이전트와 사람을 위한 규칙.

## 구조 원칙

- 엔진 로직은 `crates/nexus-core` 에만 둔다. 서버와 데스크톱 앱은 얇은 껍데기다.
- 명령줄(`crates/nexus-server/src/cli.rs`, `nexusforge` 의 하위 명령)은 로컬 API 의 클라이언트다. 127.0.0.1 의 서버에 HTTP 로 요청하고 데이터 폴더와 작업 폴더의 파일을 직접 읽거나 쓰지 않는다. 서버가 없으면 같은 포트에 띄워 쓰고 끝나면 끈다(데이터 폴더를 쓰는 프로세스는 그 포트를 잡은 하나뿐이다). 사람에게만 맡긴 일을 옵션으로 대신하지 않는다: 자동 승인 옵션(`--yes` 등), 커밋·push·실행 삭제·체크포인트 되돌리기 명령을 만들지 않는다. 사람이 없으면(표준 입력이 터미널이 아니면) 승인 게이트에서 멈춤으로 남긴다. 임시 비밀번호는 표준 출력에 한 번만 적는다.
- Studio 는 `nexus_core::model` 의 이벤트 JSON 만 보고 화면을 만든다. 화면 상태는 이벤트 목록에서 계산한다(`studio/src/lib/runState.ts`).
- SOP·스킬·하네스 프리셋·브리프 템플릿은 코드가 아니라 파일이다. 새 절차나 스택, 업종을 코드에 하드코딩하지 않는다.
- 에이전트의 명령과 파일 읽기·쓰기는 반드시 `guardrails` 를 거친 뒤 실행한다. 이를 우회하는 경로를 만들지 않는다. 작업 폴더의 파일을 여는 곳은 `guardrails::resolve` 로 경로를 얻는다(링크를 거치는 경로를 막는다). 경로를 확인하기 전에 그 경로의 파일을 열지 않는다.
- 셸 명령 문자열에 에이전트가 정한 값(파일 이름 등)을 넣을 때는 인자 하나로 감싼다(`hooks::fill_file`). 그대로 이어 붙이지 않는다.
- 로컬 API 는 `Host`·`Origin` 검사(`guard_local`)를 거친다. 이 검사를 건너뛰는 경로를 만들지 않는다.
- Studio 의 페이지(HTML)는 Content-Security-Policy 와 함께 내보낸다(`crates/nexus-server/src/csp.rs`). 스크립트는 서버의 파일과 그 페이지에 든 인라인 스크립트(해시)만 허용한다. `script-src` 에 `'unsafe-inline'`·`'unsafe-eval'`·바깥 출처를 넣지 않고, `connect-src` 를 이 서버 밖으로 넓히지 않는다. 데스크톱 앱의 창도 서버 주소를 열어 같은 정책을 받는다(`tauri.conf.json` 의 `csp` 는 그 페이지에 닿지 않는다). 화면에서 바깥 자원이 필요해지면 정책을 넓히기 전에 서버가 대신 내보낼 수 있는지 먼저 본다.
- AI 엔진 CLI 에는 도구를 주지 않는다(`engines.toml` 의 명령에서 도구를 끄고, 작업 폴더가 아닌 빈 폴더에서 실행). 엔진이 직접 파일을 쓰게 하면 하네스가 무의미해진다.
- 작업 폴더 내용 검색(`search.rs`, `search` 동작)도 하네스가 수행한다. 검색하게 하려고 엔진의 도구를 켜지 않는다. 작업 폴더의 파일 목록에 있는 파일만 보고, 보호 경로는 읽지 않으며, 찾은 내용을 이벤트나 감사 로그에 싣지 않는다.
- 참조 문서 폴더의 문서도 하네스가 읽어 엔진에 넘긴다. 작업 폴더에 복사하지 않고, 고른 폴더 밖을 읽지 않으며, 쓰는 경로를 만들지 않는다. 내용을 이벤트나 감사 로그에 싣지 않는다.
- 대화에 붙인 자료(이미지, PDF, 글 파일)는 하네스가 읽어 엔진에 넘긴다. 자료를 보게 하려고 엔진의 도구를 켜지 않는다. 자료는 실행 기록 폴더의 `attachments` 에 두고 작업 폴더에 넣지 않으며, 내용을 이벤트나 감사 로그에 싣지 않는다.
- 실행을 시작할 때 고정한 설정은 실행 기록 폴더의 `run.json`(`snapshot.rs`)에 남기고, 서버를 다시 시작한 뒤에는 그것으로 실행을 되살린다. 엔진은 id 만 적고 호출 명령은 `engines.toml` 에서 다시 읽는다. 데이터 폴더의 파일에 적힌 문자열을 명령으로 실행하는 경로를 만들지 않는다.
- 스택 샌드박스 이미지는 `templates/images/<id>/` 의 파일로 정의한다. 이미지는 사람이 Studio 에서 요청할 때만 하네스(`images.rs`)가 `docker build` 로 만든다. 인자는 고정하고 셸을 거치지 않으며, 빌드 컨텍스트는 `templates/images` 뿐이다. 에이전트가 이미지를 만들거나 바꾸는 경로, 실행 중인 컨테이너에 네트워크를 주는 경로를 만들지 않는다.
- 컨테이너는 실행(작업 폴더)마다 하나를 띄워 다시 쓴다(`sandbox.rs` 의 `run_warm`). 격리 인자는 명령마다 띄울 때와 같아야 하고(`isolation_args`), 명령이 끝날 때마다 남은 프로세스를 끝내고 임시 폴더를 비운다. 정리하지 못한 컨테이너는 다시 쓰지 않는다. 검증이 끝난 뒤에 백그라운드 프로세스가 작업 폴더를 바꿀 수 있는 경로를 만들지 않는다.
- 체크포인트 되돌리기(`Run::restore_checkpoint`)는 사람이 요청했을 때만, 진행 중이 아닌 실행에 한다. 되돌리기 전에 지금 상태를 체크포인트로 남기고, 사본이 기록한 해시와 다르면 바꾸지 않는다. 되돌리며 지우거나 덮어쓸 것이 그 "되돌리기 전" 체크포인트로 되살릴 수 없으면(무시되는 파일, 작업 폴더 안의 다른 저장소, 서브모듈 자리의 파일, 링크 너머) 작업 폴더를 바꾸기 전에 거절한다(`repo.rs` 의 `restore_hazard`). 이 확인에서 링크를 따라가지 않는다. 저장소를 연결한 실행은 git 트리로 되돌리고 커밋·브랜치는 건드리지 않는다. 무엇을 다시 할지는 되돌린 구간을 뺀 기록(`effective_events`)으로 정한다.
- 엔진이 답하는 동안의 진행(받은 바이트, 지금 적고 있는 행동)은 `Progress` 로 화면에만 보낸다. 감사 로그와 이벤트에 싣지 않는다. 적고 있는 행동은 받는 중인 답에서 하네스가 읽어 낸 종류와 대상(경로, 명령, 검색어, 이름)뿐이고 내용은 읽지도 싣지도 않는다(`drafting.rs`). 도중에 본 것으로 행동을 실행하거나 무엇을 판정하지 않는다: 행동은 답이 다 온 뒤에 가드레일을 거쳐 실행한다.
- 작업 결과 내보내기(`export.rs`)는 실행의 파일 목록만 복사하고 고른 폴더 아래에 새 폴더를 만든다. 있던 파일을 덮어쓰지 않는다. 탐색기·편집기로 여는 경로는 서버가 정한 작업 폴더뿐이다. 편집기(VS Code)로 열기 전에 서버가 작업 폴더에서 에이전트가 만들었을 수 있는 git 저장소(`export::agent_repositories`: 하네스가 만든 그대로가 아닌 맨 위 `.git`, 깊은 곳의 `.git`)를 찾고, 있으면 409 로 그 자리를 알린다. Studio 에서 사람이 확인하고 누른 요청(`confirmRepositories`)만 연다. 이 확인을 건너뛰는 경로를 만들지 않는다.
- 프로젝트 브리프 파일(`.nexus-brief.md`, `brief_file.rs`)은 사람이 프로젝트 설정 화면에서 요청했을 때만 그 이름으로만 읽고 쓴다. 원본 저장소의 작업 트리를 건드리는 유일한 예외이고, 내용이 다른 파일은 사람이 덮어쓰겠다고 해야 바꾼다.
- 장기 메모리는 전역과 저장소별로 나눈다(`memory.rs`). 저장소 메모는 그 저장소를 연결한 실행의 프롬프트에만 싣는다.
- 엔진의 모델 목록은 화면에서 추가·삭제할 수 있지만(`engines::add_model`), 엔진을 부르는 명령은 화면에서 바꾸지 않는다. 모델 id 는 셸에 들어가므로 정해진 글자만 받는다.
- `CACHEDIR.TAG` 가 있는 폴더는 빌드 캐시다. 파일 목록, 체크포인트, 저장소 변경과 커밋에 넣지 않는다(`checkpoint::is_cache_dir`).
- 엔진 인증은 CLI 에 로그인된 구독 계정을 그대로 쓴다. 인증 토큰을 꺼내 API 를 직접 호출하는 코드를 넣지 않는다.
- 기존 저장소를 다루는 git 은 `crates/nexus-core/src/repo.rs` 에서만 실행한다. 하네스 자신의 동작이므로 `sandbox::exec` 를 거치지 않지만, 인자는 고정하고 셸을 거치지 않으며 에이전트가 준 문자열을 명령으로 쓰지 않는다. 저장소의 git 훅은 끈 채로 실행한다.
- 하네스의 git 은 작업 폴더에서 저장소를 찾지 않는다(에이전트는 컨테이너 안에서 작업 폴더의 `.git` 을 자기 저장소로 바꿀 수 있다). 연결할 때 고정한 worktree 관리 폴더(실행 기록 폴더의 `worktree-admin`, 예전 실행은 원본의 `worktrees/*/gitdir` 에서 찾은 것)를 `--git-dir` 로, 작업 폴더를 `--work-tree` 로 언제나 함께 준다. 관리 폴더를 찾지 못하거나 다른 작업 폴더를 가리키면 거절하고, 작업 폴더에서 찾는 쪽으로 넘어가지 않는다. 작업 폴더 안의 다른 저장소(gitlink, 추적하지 않는 `.git` 폴더, 추적하던 파일을 바꾼 저장소)는 gitlink 로 스테이징하지 않고 원본이 기록하지 않은 gitlink 는 커밋하지 않으며(`commit_as` 가 마지막에 거절한다), 서브모듈은 diff 에서도 커밋 번호로만 보이게 하고(`diff.submodule=short`), git 이 알려 준 경로는 바꿔 쓰지 않고(UTF-8 이 아니면 거절) 그대로 확인·제외에 쓰며, 저장소·인덱스·설정을 돌리는 환경 변수(`GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE` 등)는 물려주지 않는다. 작업 폴더를 떼어 낼 때 `git worktree remove` 처럼 작업 폴더의 `.git` 을 따라가는 명령을 쓰지 않는다.
- 원본 저장소의 현재 브랜치와 작업 트리는 건드리지 않는다. 결과는 `nexus/<실행 id>` 브랜치로만 돌려보낸다.
- 원격 창구는 공개 라우터(`crates/nexus-server/src/remote/`)에 적힌 경로뿐이다: authgate 의 OAuth·로그인 경로, bearer 로 지키는 `/mcp`, 쿠키 세션으로 여는 `/approve/{id}`·`/publish/{id}`. 로컬 API(`/api/*`, 원격 관리 `/api/remote/*` 포함)와 Studio 정적 파일을 공개 라우터에 올리거나 `guard_local` 을 풀지 않는다. 공개 라우터는 `remote.toml` 이 있고 `enabled = true` 일 때만 연다.
- 원격 요청은 이 PC 의 경로와 하네스 설정을 정하지 못한다. 저장소, 하네스(`preset`), 올릴 remote(`push_remote`)는 `remote.toml` 의 프로젝트 id 로만 고르고, `remote.toml` 은 화면에서 고치지 않는다. 원격에서는 자료 붙이기와 참조 문서 폴더를 받지 않는다. 원격 도구는 원격으로 시작한 실행(`run.json` 의 `requested_by`)만 다룬다. 실행 id 는 소문자 16진수 12자리만 받는다(`engine::is_run_id`).
- 원격으로 시작·지시·재작업하는 실행의 하네스가 호스트 실행(`runtime = "host"`)이면 `remote.toml` 의 `allow_host_runtime = true` 없이는 실행을 만들기 전에 거절한다. 지시와 재작업은 그 실행의 `run.json` 에 고정한 하네스로 본다. 이 검사를 건너뛰는 원격 경로를 만들지 않는다. 원격으로 시작한 실행은 `run.json` 을 남기지 못하면 시작하지 않는다.
- 승인·반려·커밋·push·삭제·되돌리기를 MCP 도구로 만들지 않는다(도구는 `remote/mcp.rs` 의 `TOOL_SCOPES` 열두 개뿐이고 테스트로 고정한다). 승인 페이지와 올리기 페이지는 쿠키 세션과 CSRF 토큰만 받는다. bearer 토큰으로는 닿지 않아, 토큰만 가진 에이전트는 스스로 승인하거나 올리지 못한다. 원격에서는 그 실행을 시작한 `member` 계정만 답하고 올린다(이 PC 의 주인은 로컬 Studio 에서 승인할 수 있다).
- "push 를 대신 하는 경로를 만들지 않는다"의 예외는 하나다: 실행을 시작한 원격 팀원이 올리기 페이지에서 변경을 확인하고 요청했을 때만, 하네스가 그 팀원을 작성자로 커밋한 뒤 `repo.rs` 의 `push_result` 가 그 실행의 결과 브랜치(`nexus/<실행 id>`) 하나를 그 프로젝트의 `push_remote` 로 올린다. refspec 은 코드가 실행 id 로 만들고 `--force` 를 쓰지 않는다. 실행이 시작된 커밋까지의 기록이 그 remote 에 다 있고(`check_base_pushed`), 결과 브랜치에서 그 remote 에 없는 커밋이 모두 하네스가 그 실행에서 커밋한 것(실행 기록의 `repo.committed` 커밋 번호. 작성자나 메시지로 가리지 않는다)일 때만 올린다(`push_result` 안에서 본다): 소유자가 올리지 않은 커밋이 결과 브랜치와 함께 올라가는 경로를 만들지 않는다. 다른 브랜치, 강제 push, 병합, PR 생성은 하지 않고, MCP 도구와 로컬 Studio 에는 push 경로를 두지 않는다.
- 비밀번호·액세스 토큰·갱신 토큰·인가 코드·TOTP 코드를 평문으로 저장하거나 로그·이벤트·감사 기록·서버 출력에 싣지 않는다(토큰과 코드는 SHA-256 해시로만 저장). 평문으로 남는 것은 TOTP 비밀키(`accounts.json`)뿐이다. 임시 비밀번호는 관리 API 의 응답에만 한 번 싣는다.
- `crates/authgate` 는 다른 앱에도 붙이는 크레이트다. nexus 크레이트와 `rmcp` 에 의존하지 않고, 코드와 문서에 NexusForge 고유의 낱말을 넣지 않는다(`grep -rniE "nexus|sop" crates/authgate` 가 비어야 한다).
- 역할의 읽기 전용(`access: read`)과 리뷰 게이트는 프롬프트가 아니라 가드레일(`read_only_role`)로 강제한다. 읽기 전용 단계에서 쓰기·부분 수정·명령 실행이 되는 경로를 만들지 않는다.
- 단계를 건너뛸지(`optional`, `when`)는 사람의 선택과 하네스의 결정론적 판정으로만 정한다. 모델의 판단으로 단계를 건너뛰게 하지 않고, 승인·완료 게이트는 건너뛸 수 없게 둔다.
- 저장소 지침(AGENTS.md, CLAUDE.md)은 실행을 시작할 때 하네스가 한 번 읽어 실행 기록 폴더(`instructions.json`)에 고정한다. 에이전트가 실행 도중 고친 지침을 규칙으로 쓰지 않으며, 내용을 이벤트나 감사 로그에 싣지 않는다.
- 스킬은 실행 설정 스냅샷(`run.json`)에 본문과 참조 파일까지 고정한다. SOP·스냅샷에 새 필드를 더할 때는 기본값이면 싣지 않게 해(`skip_serializing_if`), 예전 스냅샷의 해시가 그대로 맞게 한다.

## 문서

`README.md` 는 무엇인지, 구성, 실행 방법, 문서 목록만 둔다. 동작과 사용법의 상세는 `docs/` 의 문서에 적는다(API 는 `docs/api.md`, 검증 스크립트는 `docs/verification.md`, 알려진 한계는 `docs/status.md` 등). 기능을 바꿨으면 해당 문서를 함께 고치고, 새 문서를 만들면 README 의 문서 목록에 더한다.

## 이벤트 계약을 바꿀 때

`EventBody`(Rust)와 `RunEventBody`(`studio/src/lib/types.ts`)를 함께 고친다. `HookExecutionResult`, `DiagnosticItem` 의 필드명은 설계서와 맞춘 snake_case 를 유지한다.

## 검증

- Rust: `cargo test --workspace`, `cargo clippy --workspace`. 서버 경계(API 를 부를 수 있는 출처, 파일 조회, 이벤트 이어받기)를 바꿨으면 `crates/nexus-server/tests/api.rs` 에 테스트를 더한다. Docker 테스트는 Docker 가 꺼져 있으면 `SKIPPED` 를 출력하고 건너뛰므로, 샌드박스를 고쳤으면 Docker 를 켜고 `-- --nocapture` 로 건너뛰지 않았는지 확인한다.
- Studio: `cd studio && npm run lint && npx tsc --noEmit && npm test && npm run build`. 린트는 Biome 의 권장 규칙이고(`studio/biome.json`, 포매터는 쓰지 않는다) 지적이 하나라도 있으면 실패한다. 규칙을 끄거나 `biome-ignore` 로 예외를 둘 때는 이유를 적는다. 훅의 의존성에 "다시 실행할 때를 알리는 값"을 일부러 넣거나 뺀 곳은 그 이유를 `biome-ignore lint/correctness/useExhaustiveDependencies` 에 적는다. 화면 상태 계산(`runState.ts`)이나 순수 도우미를 바꿨으면 `src/**/*.test.ts` 에 단위 테스트를 더한다.
- 화면을 바꿨으면 서버를 띄워 SOP 를 끝까지 실행해 보고(승인 포함), 대화형 개발로 지시 하나를 끝까지 보내 본다. `node scripts/verify-studio.mjs` 가 이 과정을 브라우저로 자동 확인한다.
- SOP 실행이나 대화 루프(`chat.rs`, `engine.rs`, `provider.rs`)를 바꿨으면 서버를 띄워 `node scripts/verify-live.mjs` 로 실제 엔진 검증을 다시 돌린다. Docker 를 쓸 수 없는 PC 에서만 `--host` 를 붙이고, 그 사실을 보고에 적는다.
- 기존 저장소 연결(`repo.rs`, 변경 탭, 커밋 경로)을 바꿨으면 `node scripts/verify-repo.mjs` 로 실제 엔진과 브라우저 검증을 다시 돌린다.
- 모바일 SOP(`sops/mobile-app.yaml`), 모바일 스킬, `expo-react-native` 프리셋을 바꿨으면 `node scripts/verify-mobile.mjs` 로 실제 엔진 검증을 다시 돌린다.
- 자료 붙이기(`attachments.rs`, 엔진의 `[engine.attachments]`, 대화 입력 칸)를 바꿨으면 `node scripts/verify-attach.mjs` 로 실제 엔진 검증을 다시 돌린다.
- 참조 문서 폴더(`reference/`, `reference` 동작, 참조 문서 칸)를 바꿨으면 `node scripts/verify-reference.mjs` 로 실제 엔진 검증을 다시 돌린다. 칸만 바꿨으면 `node scripts/verify-brief.mjs` 로 충분하다.
- 리뷰 게이트·읽기 전용 역할·단계 조건·병렬 묶음(`engine.rs` 의 단계 실행, `sop.rs` 검증)을 바꿨으면 `cargo test -p nexus-core --test harness_layers` 를 돌리고 `node scripts/verify-review.mjs` 로 실제 엔진 검증을 다시 돌린다.
- 요구사항 추적(`requirements.rs`, 완료 게이트의 판정, SOP 프롬프트의 추적 지시)을 바꿨으면 `node scripts/verify-requirements.mjs` 로 실제 엔진 검증을 다시 돌린다.
- 스택 이미지 정의(`templates/images`), 스택 프리셋, 스택 스킬, `images.rs` 를 바꿨으면 그 스택으로 `node scripts/verify-images.mjs <스택>` 을 다시 돌린다(Docker 필요). 정의를 바꿨으면 이미지가 다시 만들어지는지도 본다.
- 체크포인트 되돌리기, 대화로 이어 가기, 승인 검토 자료, 내보내기, 진행 표시, 알림, 지난 실행 고정·정리, 엔진 점검, 통계, 브리프 초안·파일을 바꿨으면 `node scripts/verify-roadmap.mjs` 를 돌린다(실제 엔진을 몇 번 부른다). 다시 쓰는 컨테이너(`run_warm`)를 바꿨으면 Docker 를 켜고 `cargo test -p nexus-core --test roadmap -- --nocapture` 로 `a_reused_container_leaves_nothing_behind_between_commands` 가 건너뛰지 않았는지 본다.
- 내용 검색(`search.rs`, `search` 동작과 그 프롬프트 설명)을 바꿨으면 `node scripts/verify-search.mjs` 로 실제 엔진 검증을 다시 돌린다.
- 실행 설정 스냅샷이나 서버를 다시 시작한 뒤 이어 가는 경로(`snapshot.rs`, `Run::open`, `ChatSession::restore`, 서버의 `ensure_live`)를 바꿨으면 `node scripts/verify-restart.mjs` 로 실제 엔진 검증을 다시 돌린다. 화면 쪽은 `node scripts/verify-brief.mjs` 가 시뮬레이션 에이전트로 확인한다.
- 미리보기(`preview.rs`, `sandbox::serve`, 미리보기 탭)를 바꿨으면 `crates/nexus-server/tests/api.rs` 의 미리보기 테스트를 돌리고, 서버를 띄워 미리보기 탭에서 시작·화면 표시·멈춤까지 확인한다. Docker 미리보기를 고쳤으면 Docker 를 켜고 확인한다.
- 프로젝트 설정 화면이나 브리프 템플릿(`templates/brief`)을 바꿨으면 `node scripts/verify-brief.mjs` 를 돌린다. 엔진을 호출하지 않아 금방 끝난다. AI 초안(`brief::draft`, `POST /api/brief/draft`, "AI 로 나머지 채우기")을 바꿨으면 `node scripts/verify-brief-ai.mjs` 로 실제 엔진 검증을 다시 돌린다.
- AI 초안은 화면의 칸만 채운다. 사람이 읽고 적용하기 전에는 실행에 쓰이지 않게 두고, 사용자가 고친 칸(`keep`)을 엔진의 답으로 덮어쓰는 경로를 만들지 않는다.
- 원격 접속(`crates/authgate`, `crates/nexus-server/src/remote/`, `remote_admin.rs`, `crates/nexus-core/src/remote.rs`, `repo.rs` 의 `push_result`, Studio 의 원격 접속 화면)을 바꿨으면 `cargo test -p authgate`, `cargo test -p nexus-server --test remote --test remote_publish`(관리 API 는 `--test api`)를 돌리고 `node scripts/verify-remote.mjs` 로 실제 엔진과 브라우저 검증을 다시 돌린다.
- 명령줄(`cli.rs`, `main.rs` 의 하위 명령 가르기)을 바꿨으면 `cargo test -p nexus-server --lib cli` 와 `cargo test -p nexus-server --test cli` 를 돌린다(한 번에 적으면 이름 거르기가 통합 테스트에도 걸려 하나도 돌지 않는다). 실행 파일을 임시 폴더와 빈 포트로 그대로 띄워 본다.
- Claude Code 안에서 서버를 띄워 `claude` 엔진을 시험할 때는 `CLAUDECODE` 환경 변수를 지우고 띄운다(`env -u CLAUDECODE ...`).

## 이 PC 의 빌드 환경

- Rust 는 GNU 툴체인(`stable-x86_64-pc-windows-gnu`)을 쓴다.
- `RUSTUP_HOME`, `CARGO_HOME` 은 한글이 없는 경로여야 한다. MinGW 링커가 한글 경로를 읽지 못한다.

## 하지 말 것

- 시뮬레이션 결과를 실제 LLM 결과처럼 표시하지 않는다. Studio 의 "시뮬레이션 에이전트" 표시를 지우지 않는다.
- 요구사항 판정의 근거에 에이전트의 말(메시지, 문서의 완료 표시)을 쓰지 않는다. 근거는 테스트 파일과 하네스가 직접 돌린 검증의 출력뿐이다.
- 리뷰 게이트의 지적(P1~P5)도 에이전트의 말이다. 실행을 막는 데(P1 재작업)만 쓰고, 완료나 통과의 근거로 쓰지 않는다. 재작업 횟수 한도(`max_rounds`)를 없애거나, P1 이 남은 변경을 사람의 확인 표시 없이 커밋하는 화면 경로를 만들지 않는다.
- 개선 제안은 사람이 승인해야만 반영된다. 자동 승인, 규칙 삭제·수정 제안, `insights::validate` 를 건너뛰는 경로를 만들지 않는다.
- 명령 실행은 `sandbox::exec` 하나로만 한다. 예외는 미리보기 서버로, `sandbox::serve` 로만 띄운다. Docker 를 쓸 수 없을 때 호스트 실행으로 조용히 넘어가게 만들지 않는다.
- 미리보기(`preview.rs`, `sandbox::serve`)는 사람이 Studio 에서 요청할 때만 띄운다. 명령은 하네스의 `[preview] command` 뿐이고, 에이전트가 띄우거나 멈추거나 명령을 정하게 하지 않는다. 포트는 127.0.0.1 에만 열고, 서버 출력은 이벤트나 감사 로그에 싣지 않는다.
- 서버의 CORS 를 모든 출처로 열지 않는다. 로컬 API 는 파일을 쓰고 명령을 실행하며, 이 PC 의 폴더 이름을 알려 준다.
- 폴더 둘러보기(`folders.rs`, `POST /api/folders`)는 폴더 이름과 git 저장소 여부만 돌려준다. 파일 이름이나 내용을 돌려주게 넓히지 않는다.
- 시크릿 경고가 있는 변경을 사람의 확인 표시 없이 커밋하는 경로를 만들지 않는다. 커밋 전 시크릿 스캔(`RepoLink::commit`)을 건너뛰는 옵션을 넣지 않는다.
- 실행 삭제(`POST /api/runs/{id}/delete`)는 사람이 지난 실행 목록에서 요청했을 때만 한다(한꺼번에 정리도 사람이 묶음을 고르고 확인한 뒤 하나씩 지운다). 고정한 실행은 지우지 않는다. 자동 정리, 진행 중인 실행 삭제, 결과 브랜치(`nexus/<실행 id>`)를 지우는 경로를 만들지 않는다. worktree 는 `repo.rs` 의 `detach` 로만 떼어 낸다.
- 에이전트가 커밋·브랜치 변경·push 를 하게 만들지 않는다. 커밋은 사람이 변경을 확인하고 요청했을 때만 하네스가 한다. 하네스는 자기가 이 실행에서 만든 커밋 위에만, 분리된 HEAD 에서만 커밋한다: 작업 폴더의 HEAD 까지에 다른 커밋(소유자가 작업 폴더에서 직접 한 커밋 등)이 있거나 HEAD 가 브랜치를 가리키면 커밋하지 않고 결과 브랜치도 옮기지 않는다(`commit_as` 의 `refuse_foreign_head`, `refuse_attached_head`). 거절할 때 작업 폴더 안에서 git 을 실행하라고 안내하지 않고, 안내하는 명령이 브랜치를 따라가 옮기지 않게 한다(`--no-deref`). 자동 커밋, 확인한 내용과 다른 내용을 커밋하는 경로, push 나 병합을 대신 하는 경로를 만들지 않는다. 예외는 구조 원칙에 적은 원격 올리기 페이지의 결과 브랜치 push 하나다.
