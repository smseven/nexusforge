# NexusForge 다면 평가 및 문제점·개선점 보고서

> **작성일**: 2026-12-14  
> **평가 범위**: `crates/nexus-core`, `crates/nexus-server`, `desktop/src-tauri`, `studio/`, `sops/`, `skills/`, `templates/`, `scripts/`, `engines.toml`, `harness.toml`, `docs/PRD.md` 전체 코드베이스 정밀 점검 기준

---

## 1. 총평 및 다면 평가 요약

NexusForge는 **"에이전트 = 모델 + 하네스"**라는 명확한 철학을 실제 동작하는 소프트웨어로 구현한 매우 인상적인 프로젝트입니다. 특히 AI CLI에서 도구를 제거하고 모든 파일·명령 실행을 Rust 하네스가 중재하는 제어 역전(IoC) 구조, 이벤트 소싱 기반의 UI/재개 설계, 그리고 `README.md`·`PRD.md`에서 동작하는 것과 아직 아닌 것을 솔직하게 구분하는 엔지니어링 태도가 강점입니다.

다만 **보안 경계가 핵심 가치인 도구임에도 하네스·서버 경계에서 실제 우회 가능한 치명적 취약점**이 여러 곳 발견되었고, **실제 LLM 장기 실행에서의 신뢰성·동시성·모듈화·CI 체계**는 프로덕션/배포 단계로 넘어가기 전에 보강이 필요합니다.

| 평가 영역 | 등급 | 핵심 강점 | 핵심 문제점 |
| --- | :---: | --- | --- |
| **아키텍처·철학** | **A-** | 이벤트 소싱, 도구 없는 CLI 제어 역전, 파일 기반 SOP/스킬/프리셋 확장성 | `chat.rs`·`lib.rs`·`Studio.tsx` 거대화, `engine.rs`↔`chat.rs` 루프 이중화 |
| **보안·하네스** | **C+** | Docker 기본 격리, `reference` 심볼릭 링크 차단, 추가 전용 개선 제안, `git` 훅 비활성화 | 셸 줄바꿈/`&` 우회, `post_edit` `{file}` 인젝션, 작업공간 심볼릭 링크 탈출, 로컬 API DNS Rebinding/CSRF |
| **에이전트 루프·신뢰성** | **B-** | 재개 가능한 `run.json` 스냅샷, 시크릿 재스캔, 서킷 브레이커, `search`/`reference` 동작 | 자가 수정 우회 버그, 대화형 중단 미작동, JSON 추출 취약, 프로세스 트리 누수, 12회 고정 한도 |
| **SOP 오케스트레이션** | **B** | 역할 그래프 시각화, 승인 게이트, 요구사항 코드 판정, 모바일 원스톱 SOP | 단방향 선형 실행, 승인 반려 시 재작업 불가, Write-only 체크포인트, LLM에도 `650ms` 강제 지연 |
| **프론트엔드·UX** | **B** | 깔끔한 다크/라이트 UI, `deriveRun` 순수 상태 계산, Esc 스택·IME·이탈 경고 | 실패 SOP 재개 시 SSE 멈춤 버그, SSE 재연결/lag 복구 부재, `Studio.tsx` 37개 상태, 모달 접근성 |
| **데스크톱·운영성** | **C+** | Tauri 단일 바이너리 내장 서버 구조, 로컬 포트 바인딩 | 설치판 `resource_dir` 쓰기 실패, 종료 훅/단일 인스턴스/CSP 부재, 관찰성(`tracing`/토큰량) 전무 |
| **테스트·CI·제품 완성도** | **B-** | `nexus-core` 130개 고품질 테스트 + 11개 실엔진/브라우저 E2E 스크립트 | `nexus-server`·`studio`·`desktop` 단위 테스트 0건, CI 전무, Node 외 스택·Codex/Gemini 미검증 |

---

## 2. 유지·발전할 핵심 강점

1. **선명한 하네스 중심 설계(Control Inversion)**
   - Claude CLI에 `--tools "" --setting-sources "" --strict-mcp-config --disable-slash-commands --no-session-persistence`를 강제하고 빈 `engine-cwd`에서 실행([engines.toml](../engines.toml#L17-L30), [lib.rs](../crates/nexus-server/src/lib.rs#L317-L319))하여 모델의 사이드 이펙트를 구조적으로 차단합니다.
   - Docker 미가동 시 호스트 실행으로 조용히 폴백하지 않는 실패 안전(Fail-closed) 원칙([sandbox.rs](../crates/nexus-core/src/sandbox.rs#L138-L142))이 잘 지켜지고 있습니다.
2. **단일 이벤트 계약과 스냅샷 영속화**
   - `EventBody`([model.rs](../crates/nexus-core/src/model.rs#L149-L248))와 `RunEventBody`([types.ts](../studio/src/lib/types.ts#L326-L365))가 1:1로 맞물리며, `deriveRun`([runState.ts](../studio/src/lib/runState.ts#L46-L227))이 이벤트 목록만으로 화면 상태를 결정적으로 계산합니다.
   - `run.json` 스냅샷에 엔진 실행 명령 문자열을 저장하지 않고 ID만 보관한 뒤 `engines.toml`에서 재해석하는 설계([snapshot.rs](../crates/nexus-core/src/snapshot.rs#L34-L97))가 안전합니다.
3. **로컬 환경에 밀착된 실용 기능**
   - `git worktree` 기반 원본 브랜치 무손상 격리([repo.rs](../crates/nexus-core/src/repo.rs#L226-L237)), Office(`undoc`)·한글(`unhwp`) 참조 문서 변환([reference/](../crates/nexus-core/src/reference/mod.rs)), 내용 판별 기반 첨부 파일 처리([attachments.rs](../crates/nexus-core/src/attachments.rs#L51-L70)), 코드 근거 기반 요구사항 추적([requirements.rs](../crates/nexus-core/src/requirements.rs)) 등 국내 실무 환경에서 바로 쓸 수 있는 요소가 충실합니다.
4. **추가 전용·사람 승인 기반 개선 제안(`insights.rs`)**
   - 규칙 삭제·수정을 형식상 표현할 수 없게 막고, 완화/강화 분류를 LLM이 아닌 Rust 코드가 판정하며 승인 시 재검증합니다([insights.rs](../crates/nexus-core/src/insights.rs#L123-L224)).
5. **정직한 범위 관리와 검증 문화**
   - `nexus-core`에 130개의 실질적 테스트(실제 `node --test`, `git` worktree, 서버 재시작 시뮬레이션 포함)와 11개의 E2E 인수 검증 스크립트가 구축되어 있습니다.

---

## 3. 치명적·고위험 문제점 (P0 — 즉시 수정 권장)

> [!CAUTION]
> 아래 10개 항목은 **실제 코드에서 확인된 보안 경계 우회 또는 핵심 기능 오작동 버그**입니다. 외부 배포나 타인 사용 전에 우선 해결해야 합니다.

### 3.1 보안·하네스 경계 결함

1. **명령 가드레일의 줄바꿈(`\n`)·단일 `&` 셸 우회** — [guardrails.rs](../crates/nexus-core/src/guardrails.rs#L20-L49), [chat.rs](../crates/nexus-core/src/chat.rs#L1287)
   - `normalize()`가 `\n`, `\r`을 공백으로 합친 문자열로만 검사하지만, 실제 실행(`sandbox::exec`)에는 **원본 `command` 문자열**을 `sh -c` / `cmd /C`에 그대로 넘깁니다. `node -v\n<임의 명령>` 형태가 허용 목록을 통과해 두 번째 줄이 실행됩니다.
   - `SHELL_OPERATORS`가 `["&&", "||", ";", "|", ">", "`", "$("]`만 검사해 단일 `&`(Windows `cmd` 명령 구분자 / Unix 백그라운드), `<`, `()`, 따옴표 우회(`r""m -rf`), Windows `^` 이스케이프를 놓칩니다.
   - **개선**: 개행·제어문자·`&`·`<`·`()`·따옴표 이스케이프를 거부하거나, `shlex` 파싱으로 argv를 분해해 셸 없이 직접 실행하고 검증된 argv만 전달해야 합니다.

2. **`post_edit` 훅의 `{file}` 셸 명령 인젝션** — [hooks.rs](../crates/nexus-core/src/hooks.rs#L220-L231), [guardrails.rs](../crates/nexus-core/src/guardrails.rs#L75-L92)
   - `template.replace("{file}", file)`로 문자열을 단순 치환한 뒤 `guardrails::check_command` 없이 `sandbox::exec`(`sh -c`/`cmd /C`)로 실행합니다.
   - `guardrails::check_path`가 파일명의 `;`, `&`, `$()`, 공백 등 셸 메타문자를 막지 않아, 에이전트가 `a;...;.js` 같은 파일을 쓰면 수정 후 훅 실행 단계에서 가드레일을 우회한 임의 명령 실행이 가능합니다.
   - **개선**: `{file}`을 셸 인자(`sh -c 'node --check "$1"' _ "$file"`)로 전달하거나 파일명 허용 문자/셸 이스케이프를 강제해야 합니다.

3. **작업공간 심볼릭 링크·정션으로 Docker 샌드박스 탈출 및 보호 경로 우회** — [guardrails.rs](../crates/nexus-core/src/guardrails.rs#L75-L92), [chat.rs](../crates/nexus-core/src/chat.rs#L1001), [checkpoint.rs](../crates/nexus-core/src/checkpoint.rs#L8-L21), [lib.rs](../crates/nexus-server/src/lib.rs#L823-L838)
   - `reference/scan.rs`에는 구현되어 있는 `symlink_metadata` + `canonicalize().starts_with(root)` 검증이 **정작 작업공간 경로 검사(`guardrails::check_path`)에는 없습니다**.
   - Docker 안에서 허용된 `node` 명령으로 `/workspace/link -> ../../../engines.toml` 같은 심볼릭 링크를 만들거나, 연결된 git 저장소에 추적된 심볼릭 링크가 있으면(`repo.rs:233`에 `-c core.symlinks=false` 누락), 호스트에서 동작하는 Rust 하네스(`Read`/`Edit`/`Write`/`search`/`checkpoint`/`GET /api/runs/{id}/file`)가 호스트의 임의 파일이나 `.env`를 읽고 쓸 수 있습니다.
   - **개선**: `reference/scan.rs`의 `resolve()` 수준 경로 검증 함수를 공용화해 모든 작업공간 파일 I/O·체크포인트·HTTP 파일 조회에 강제하고, `repo.rs`에서 `core.symlinks=false` 및 smudge/clean 필터 비활성화를 추가해야 합니다.

4. **로컬 API의 DNS Rebinding·CSRF 및 임의 `harnessToml`/`harness/save`를 통한 호스트 RCE** — [lib.rs](../crates/nexus-server/src/lib.rs#L231-L234), [lib.rs](../crates/nexus-server/src/lib.rs#L589-L593), [lib.rs](../crates/nexus-server/src/lib.rs#L1102-L1132), [generator.rs](../crates/nexus-core/src/generator.rs#L172-L183)
   - `127.0.0.1`에 바인딩하지만 `Host` 헤더 검증과 인증 토큰이 없어 브라우저 DNS Rebinding 공격으로 CORS를 우회할 수 있습니다.
   - `POST /api/runs/{id}/stop`, `/resume`, `/api/chat/{id}/stop`, `/api/memory/{id}/delete`는 JSON 본문이 없어 일반 교차 출처 POST(CSRF)가 preflight 없이 도달합니다.
   - `POST /api/runs`·`/api/chat`은 요청 본문의 `harnessToml`로 `runtime = "host"`와 임의 `pre_exit` 명령을 주입할 수 있고, `POST /api/harness/save`는 PC의 임의 기존 폴더(서버 자신의 `<root>/harness.toml` 포함)에 파일을 덮어쓸 수 있습니다.
   - **개선**: `Host` 헤더 화이트리스트(`127.0.0.1:<port>`, `localhost:<port>`) + `Origin`/`Sec-Fetch-Site` 검사 또는 실행별 랜덤 세션 토큰(또는 커스텀 헤더) 미들웨어를 추가하고, API를 통한 `docker → host` 다운그레이드와 임의 경로 쓰기를 제한해야 합니다.

5. **`Action::Write`에서 가드레일 검사 전 호스트 파일 읽기** — [chat.rs](../crates/nexus-core/src/chat.rs#L1173-L1183)
   - `run.repo().is_some()`일 때 `guardrails::check_path(cfg, &path)`를 호출하기 **전에** `std::fs::read_to_string(workspace.join(&path))`를 먼저 실행합니다. 절대 경로나 Windows UNC 경로(`\\host\share\x`), 장치 파일(`CON`, `/dev/zero`)이 들어오면 가드레일보다 먼저 호스트 I/O(또는 SMB 인증 누출·스레드 행)가 발생합니다.
   - **개선**: `guardrails::check_write` + 심볼릭 링크 검증을 최상단으로 올리고, 파일 크기 확인은 `metadata().len()`으로 먼저 수행해야 합니다.

6. **`git diff` 글로벌 설정에 의한 커밋 전 시크릿 스캔 무력화** — [repo.rs](../crates/nexus-core/src/repo.rs#L118-L159)
   - `scan_added_lines`가 `+++ b/` 접두사만 파싱하는데, `repo::git()`이 `diff.noprefix=false`·`diff.mnemonicPrefix=false`(또는 `--src-prefix=a/ --dst-prefix=b/`)를 강제하지 않습니다. 사용자 `~/.gitconfig`에 `diff.noprefix = true`가 있으면 `strip_prefix("b/")`가 모두 `None`이 되어 **모든 시크릿 경고가 조용히 0건 처리**되고 커밋이 통과합니다.
   - **개선**: `git diff`에 `--src-prefix=a/ --dst-prefix=b/`를 고정 전달하고, 경로 파싱 실패 시 Fail-closed로 처리해야 합니다.

### 3.2 핵심 기능·정합성 버그

7. **자가 수정(Self-heal) 우회 및 LLM SOP `hooks_ok` 항상 `true` 버그** — [chat.rs](../crates/nexus-core/src/chat.rs#L1302-L1364), [engine.rs](../crates/nexus-core/src/engine.rs#L589-L594)
   - `ChatSession::work` 종료 조건(`chat.rs:1362`)이 `!must_continue && reply.done`만 확인하고 **`failures == 0`을 확인하지 않습니다**. 에이전트가 깨진 코드를 써서 훅이 실패(`failures = 1`)한 뒤 다음 턴에 파일 수정 없이 `done: true`만 반환하면 그대로 성공 종료됩니다.
   - 또한 `Engine::agent_step`([engine.rs](../crates/nexus-core/src/engine.rs#L593))이 LLM SOP 단계에 대해 무조건 `Ok((attempts, true))`를 반환하므로, 수정 후 훅이 실패해도 `hooks_ok`가 항상 `true`로 기록됩니다.

8. **실패한 비저장소 SOP 재개 시 Studio 화면 멈춤 버그** — [Studio.tsx](../studio/src/components/Studio.tsx#L538-L547), [Studio.tsx](../studio/src/components/Studio.tsx#L588-L596), [api.ts](../studio/src/lib/api.ts#L124-L126)
   - 저장소 없이 시작한 SOP가 실패(`run.failed`)하면 `subscribe()`가 `EventSource`를 닫습니다(`keepOpen = repo !== undefined`). 이후 사용자가 **"실패한 단계부터 다시"**(`resumeSop`)를 누르면 서버는 재개되지만 프론트엔드가 SSE를 다시 구독하지 않아 새로고침 전까지 화면이 멈춰 있습니다.

9. **대화형 중단(`stop`)이 진행 중인 LLM 호출을 끊지 못하고 반환 행동을 실행** — [chat.rs](../crates/nexus-core/src/chat.rs#L936-L943), [chat.rs](../crates/nexus-core/src/chat.rs#L983)
   - SOP 모드와 달리 대화형 모드는 `tokio::select!`로 취소 신호를 감시하지 않고 `complete_with(...).await`를 끝까지 대기(최대 180~240초)합니다. 더구나 await 직후 `self.cancel`을 재확인하지 않아, 중단 버튼을 누른 뒤 도착한 `Write`/`Edit`/`Run` 행동이 그대로 실행됩니다.

10. **Tauri 설치판에서 개선 제안 승인 시 읽기 전용 `resource_dir` 쓰기 실패** — [main.rs](../desktop/src-tauri/src/main.rs#L13-L25), [insights.rs](../crates/nexus-core/src/insights.rs#L371-L415)
    - 데스크톱 설치판에서 `root`가 앱 설치 폴더(`resource_dir`)를 가리키는데, 개선 제안 승인(`insights::resolve`)은 `root` 내부의 `skills/`와 `harness.toml`에 직접 씁니다. `Program Files` 설치 시 권한 오류로 실패하고, 사용자 폴더 설치라도 앱 업데이트 시 승인한 스킬과 하네스 변경이 덮어써져 유실됩니다.
    - **개선**: 번들 기본 리소스(`resource_dir`)와 사용자 오버라이드(`app_data_dir`)를 계층화(overlay)해 쓰기는 항상 `app_data_dir`에만 일어나도록 분리해야 합니다.

---

## 4. 주요 품질·신뢰성·확장성 문제점 (P1 — 중기 개선)

### 4.1 추가 보안·플랫폼 엣지 케이스
- **Windows 경로·장치명·UNC 허점**: `guardrails::check_path`가 NTFS ADS(`.env::$DATA`), 후행 공백(`".env "`), 예약 장치명(`CON`, `NUL`, `PRN`), 다중 세그먼트 `blocked_paths`(`"config/secrets"` 미매칭)을 막지 못합니다([guardrails.rs](../crates/nexus-core/src/guardrails.rs#L84-L90)). `/api/folders` 등도 UNC 경로(`\\host\share`)를 허용해 SMB 요청/행 유발 가능성이 있습니다([folders.rs](../crates/nexus-core/src/folders.rs#L78-L94)).
- **Docker 플래그 인젝션 및 UID 문제**: `sandbox.image`·`sandbox.network`가 `-` 시작 여부 검증 없이 `docker run`에 전달됩니다([sandbox.rs](../crates/nexus-core/src/sandbox.rs#L43-L68)). 또한 `--user` 미지정으로 Linux 호스트에서는 컨테이너가 생성한 root 소유 파일 삭제가 실패할 수 있습니다.
- **허용 명령(`git diff`, `node`)을 통한 보호 경로 열람**: `harness.toml:13`의 `git diff`는 `--no-index .env /dev/null`이나 `--output=<file>`로 `blocked_paths`와 `check_write`를 우회할 수 있고, `AGENT_BLOCKED_GIT`는 `git -c ... commit` 같은 플래그 삽입 형태를 놓칠 수 있습니다([repo.rs](../crates/nexus-core/src/repo.rs#L26-L41)).
- **시크릿 스캐너 사각지대**: `hardcoded_secret` 정규식이 따옴표(`"..."`)를 필수로 요구해 `.env`/YAML의 `PASSWORD=supersecret123` 형태를 잡지 못하며, GitHub(`ghp_`, `github_pat_`), Slack(`xoxb-`), Google(`AIza`), DB 접속 URL, JWT 패턴이 빠져 있습니다([guardrails.rs](../crates/nexus-core/src/guardrails.rs#L51-L61)).
- **`insights::validate` 경로 우회**: `NEVER_ALLOW`가 `/bin/sh`, `cmd.exe` 같은 절대경로/확장자 형태나 `python`/`perl`/`env`/`xargs`를 거르지 못합니다([insights.rs](../crates/nexus-core/src/insights.rs#L173-L222)).
- **`engines.toml`의 `gemini` 도구 미차단**: `gemini {model_arg} -p ""`에 도구 비활성화 플래그가 없어([engines.toml](../engines.toml#L113)), 실제 실행 시 `AGENTS.md`의 "AI 엔진 CLI에는 도구를 주지 않는다" 원칙을 위반합니다.

### 4.2 에이전트 루프·프로세스·실전 버그
- **자식 프로세스 트리 누수(고아 프로세스)**: `cmd /C`·`sh -c`로 실행한 CLI를 취소할 때 `kill_on_drop`은 셸만 죽이고 손자 프로세스(`claude`/`node`)를 남깁니다([engines.rs](../crates/nexus-core/src/engines.rs#L231-L256)). Windows 타임아웃에서는 `child`가 drop된 뒤 `taskkill`을 호출하는 레이스가 있고, Unix `kill_tree`는 완전한 no-op입니다([hooks.rs](../crates/nexus-core/src/hooks.rs#L50-L51)).
- **취약한 JSON 추출 및 SOP 빈 응답 루프**: `extract_json`([chat.rs](../crates/nexus-core/src/chat.rs#L88-L122))이 첫 `{`만 잘라 파싱하므로 본문 서두에 `{id}` 같은 문구가 섞이면 바로 실패합니다. 또한 `sop_mode`([chat.rs](../crates/nexus-core/src/chat.rs#L952-L960))는 빈 응답 필터를 건너뛰어 `{}` 반복 시 12턴을 낭비합니다.
- **경직된 한도와 불균형 프롬프트 예산**: `MAX_ITERATIONS = 12`가 전역 고정이고([chat.rs](../crates/nexus-core/src/chat.rs#L25)), `TRANSCRIPT_BUDGET = 28_000`자 대비 `RESULTS:`는 길이 제한 없이 삽입되어 파일 3~4개만 읽어도 대화형 초기 사용자 지시(`t.remove(0)`)까지 밀려납니다([chat.rs](../crates/nexus-core/src/chat.rs#L464-L467)). 스트리밍이 없어 180~240초 동안 중간 진행이 보이지 않습니다.
- **세 가지 숨은 기능 버그**:
  1. **첨부 파일 영구 읽기 불가**: `attachments::safe_name`이 `trim` 후 80자 자르기를 수행하고 중복 접미사 `-{n}`을 붙여 80자를 넘기면, `Store::read`의 `name != safe_name(name)` 검증에 영구 거절됩니다([attachments.rs](../crates/nexus-core/src/attachments.rs#L112-L161)).
  2. **요구사항 판정 오판**: `requirements::line_result`가 `fail`/`failure`를 통과 표시(`✔`, `ok`)보다 먼저 검사해, `✔ AC-1: returns 400 on auth failure` 같은 통과 테스트를 **`Failed`로 오판**합니다([requirements.rs](../crates/nexus-core/src/requirements.rs#L132-L142)).
  3. **과거 대화 열기 시 상단 바 불일치**: `openRun`이 과거 대화를 열 때 `engineId`/`modelId`를 복원하지 않아 이전 선택 엔진과 첨부 가능 형식이 잘못 표시됩니다([Studio.tsx](../studio/src/components/Studio.tsx#L623-L638)).

### 4.3 SOP 오케스트레이션 한계
- **승인 반려 시 재작업 불가**: 반려하면 전체 실행이 즉시 `Failed`로 끝나고 사유 입력 필드가 없습니다([engine.rs](../crates/nexus-core/src/engine.rs#L439-L457)). 재개해도 같은 산출물로 승인 화면만 반복됩니다.
- **완료 게이트(`Gate::Exit`) 실패 시 복구 불가**: 커버리지·요구사항 미달로 `exit` 단계가 실패하면 재개해도 `exit`만 다시 돌아 영구 실패합니다.
- **단방향 선형 실행 & Write-only 체크포인트**: `depends_on`/병렬 실행/분기·회귀가 없고, `checkpoints/<step>`은 저장만 할 뿐 롤백·복구 기능이 없습니다([engine.rs](../crates/nexus-core/src/engine.rs#L180-L189)).
- **실제 LLM 실행의 불필요한 지연**: 기본 `NEXUS_PACE_MS=650`이 시뮬레이션뿐 아니라 실제 LLM SOP 이벤트에도 모두 적용되어 13단계 실행에서 수십 초를 허비합니다([engine.rs](../crates/nexus-core/src/engine.rs#L350-L374)).

### 4.4 동시성·SSE 안정성·성능 병목
- **SSE 재연결·동기화 부재**: 클라이언트 `subscribe()`가 `onerror`에서 즉시 `source.close()`를 호출해 브라우저 자동 재연결을 끄고([api.ts](../studio/src/lib/api.ts#L128-L132)), 서버는 `id:`/`Last-Event-ID`를 지원하지 않으며 `BroadcastStream`의 `Lagged` 오류를 `.ok()`로 조용히 버려 UI 상태가 영구 어긋날 수 있습니다([lib.rs](../crates/nexus-server/src/lib.rs#L482-L488)).
- **Tokio 비동기 스레드 블로킹 & 동시성 레이스**:
  - `Run::emit_at`이 `std::sync::Mutex`를 잡은 채 동기 파일 쓰기를 수행하며 쓰기 오류를 무시합니다([engine.rs](../crates/nexus-core/src/engine.rs#L270-L293)).
  - `RepoLink::commit`의 `tree == expected_tree` 확인과 `git commit` 사이 락이 없어 동시 `changes`/`chat` 시 검토하지 않은 내용이 커밋될 TOCTOU 레이스가 존재합니다([repo.rs](../crates/nexus-core/src/repo.rs#L386-L450)).
  - `MemoryStore`([memory.rs](../crates/nexus-core/src/memory.rs#L44-L91))와 `insights::resolve`([insights.rs](../crates/nexus-core/src/insights.rs#L415-L432))는 락·원자적 쓰기 없이 파일을 덮어쓰며, `run_delete`와 `resume_run` 사이 경쟁 상태가 있습니다([lib.rs](../crates/nexus-server/src/lib.rs#L956-L979)).
- **주요 성능·메모리 병목**:
  - **OOM 위험**: `sandbox.rs`·`hooks.rs`·`engines.rs`의 `stdout`/`stderr` `read_to_end`에 바이트 상한이 없어 수다스러운 명령 하나가 서버 메모리를 고갈시킬 수 있습니다. `GET /api/runs/{id}/file`도 전체 파일을 메모리에 올린 뒤 200KB로 자릅니다([lib.rs](../crates/nexus-server/src/lib.rs#L833-L836)).
  - **컨테이너 기동 지연**: 명령마다·수정 파일마다 새 `docker run`을 띄워 PRD의 훅 지연 `< 500ms` 목표를 구조적으로 넘깁니다(명령당 ~1초).
  - **반복 재파싱·재변환**: `GET /api/runs`·`/api/insights`가 매번 모든 `audit.jsonl`을 처음부터 파싱하고([history.rs](../crates/nexus-core/src/history.rs#L53-L128)), 참조 문서 `prepare()`가 턴마다 `on_demand` 문서까지 순차 변환하며 64MB 캐시 초과 시 전체 캐시를 비웁니다([convert.rs](../crates/nexus-core/src/reference/convert.rs#L146-L149)).
  - **UI·메모리 누수**: 서버 `AppState.runs`/`chats`는 삭제 전까지 영구 상주하고, 프론트엔드는 SSE 이벤트마다 `deriveRun`·필터링을 전체 배열에 재실행하며 가상화 없이 DOM을 누적합니다.

---

## 5. 구조·UX·운영성·테스트·PRD 갭 (P2)

### 5.1 코드 구조 및 유지보수성
- **거대 파일 집중**: `chat.rs`(1,391줄), `Studio.tsx`(1,370줄, `useState` 37개), `globals.css`(2,606줄 단일 CSS), `nexus-server/src/lib.rs`(1,137줄), `engine.rs`(704줄).
- **로직 중복과 추상화 누수**: `LlmProvider::act`가 실제로는 `bail!`하고([provider.rs](../crates/nexus-core/src/provider.rs#L51)) `engine.rs`가 `ChatSession::run_sop_step`으로 분기하면서 액션 실행·가드레일·훅 루프가 `engine.rs`와 `chat.rs`에 이중 구현되었습니다. 그 결과 `step.verify`, `hooks_ok`, `pace_ms` 동작이 시뮬레이션과 실제 LLM 간에 어긋났습니다.
- **전역 메모리 오염 & 안전하지 않은 기본값**: `MemoryStore`가 단일 전역 파일이라 프로젝트·저장소 간 규칙이 섞입니다([memory.rs](../crates/nexus-core/src/memory.rs#L34-L36)). `HarnessConfig::default()`는 `harness.toml` 누락 시 `Runtime::Host` + 빈 허용 목록으로 폴백합니다([config.rs](../crates/nexus-core/src/config.rs#L44-L56)).
- **관찰성(Observability) 부재**: `tracing`/`log`가 전혀 없고 `EngineCall` 이벤트에 토큰 수·프롬프트 길이·재시도 횟수·오류 유형이 없어 품질·비용 분석이 어렵습니다.

### 5.2 UX·접근성·데스크톱 패키징
- **접근성(a11y)**: 5개 모달 모두 포커스 트랩과 닫힘 시 포커스 복원이 없고, 우측 사이드 패널 탭에 `role="tablist"`/`aria-selected`가 빠져 있으며([Studio.tsx](../studio/src/components/Studio.tsx#L1232-L1239)), 에러 배너를 닫을 수 없습니다([Studio.tsx](../studio/src/components/Studio.tsx#L1222)). `Graph.tsx`의 `requestAnimationFrame` SVG 패킷 애니메이션은 `prefers-reduced-motion`을 따르지 않습니다.
- **Tauri 데스크톱 미비점**: 앱 종료 시 실행 중인 CLI/Docker를 정리하는 `ExitRequested` 훅이 없고, 단일 인스턴스 잠금이 없어 2개 실행 시 임의 포트로 열려 `app_data_dir` 동시 오염 및 `localStorage` 초기화를 유발합니다([main.rs](../desktop/src-tauri/src/main.rs#L33-L56)). `tauri.conf.json`에 `security.csp: null`, `beforeBuildCommand` 누락, Windows(`nsis`) 단일 타깃만 설정되어 있습니다.

### 5.3 테스트·CI 및 PRD 대비 제품 갭
- **테스트 사각지대와 CI 부재**:
  - `crates/nexus-server`, `desktop/src-tauri`, `studio/` 모두 자동 단위·통합 테스트가 **0건**이며 `studio`에 ESLint도 없습니다.
  - `.github/workflows`가 전혀 없어 push/PR 자동 검증이 돌지 않습니다.
  - `scripts/verify-*.mjs` 9개에 `target/debug/nexusforge.exe`, `C:/Program Files/Google/Chrome/...`, `../.nexus/browser-check/...`가 하드코딩되어 Windows 특정 환경에 강하게 종속됩니다.
- **PRD 대비 미구현·미검증 영역**:
  - Node.js 외 5개 스택 프리셋(Next.js, FastAPI, Rust, Spring Boot, Expo)은 설정 파싱만 검증됐고 실제 이미지/도구체인으로 끝까지 검증되지 않았습니다(의존성 포함 이미지 빌더 부재가 핵심 병목).
  - 구독 CLI 어댑터는 사실상 `claude` 1종만 실검증(`codex` 모델 미지원, `gemini` 미설치·도구 미차단) 상태이며, 온프레미스/프라이빗 LLM 엔드포인트(PRD 6절)가 없습니다.
  - PRD의 CLI·IDE 확장, 상용화 스킬(인증/결제/i18n/SEO), 레거시 AST/의존성 인덱스, 성공 지표 통계 대시보드는 미구현 상태입니다.

---

## 6. 우선순위별 개선 로드맵

| 단계 | 목표 | 핵심 작업 항목 |
| :---: | --- | --- |
| **Phase 1**<br>(1~2주) | **보안 경계 봉합 & 치명 버그 수정** | ① `guardrails::check_command` 셸 파싱/개행·`&` 차단 및 `hooks.rs` `{file}` 안전 인자 전달<br>② 공용 `resolve_workspace_path`(심볼릭 링크·정션·UNC·장치명 차단) 전 경로 적용<br>③ 로컬 API `Host`·`Origin`/세션 토큰 미들웨어 및 `harness/save`·`runtime` 제한<br>④ `Action::Write` 선검사 수정, `repo.rs` `--src-prefix=a/ --dst-prefix=b/`·`core.symlinks=false` 강제<br>⑤ 자가 수정 `failures == 0`·`hooks_ok` 수정, 대화형 `stop()` `select!` 적용, `resumeSop` SSE 재구독 수정<br>⑥ `attachments::safe_name`·`requirements::line_result`·`openRun` 엔진 동기화 버그 수정 |
| **Phase 2**<br>(2~3주) | **실행 신뢰성·동시성·데스크톱 안정화** | ① 자식 프로세스 그룹/트리 정리(`kill_tree` Unix 구현 + Windows drop 전 종료)<br>② `stdout`/`stderr` 바이트 상한 및 `GET /api/runs/{id}/file` 부분 읽기 적용<br>③ SSE `id:`/`Last-Event-ID` + 자동 재연결 + `seq` 중복 제거 + lag 재동기화<br>④ 실행별 git 락 + `commit-tree`/`update-ref` 원자 커밋, `MemoryStore`/`insights` 원자 쓰기<br>⑤ Tauri `resource_dir` vs `app_data_dir` 오버레이 분리, 단일 인스턴스·종료 훅 추가<br>⑥ `engines.toml` `gemini` 도구 비활성화 확인 또는 실험적 표시/격리 |
| **Phase 3**<br>(3~4주) | **에이전트·SOP 실사용성 도약** | ① `extract_json` 다중 블록 스캔 + `sop_mode` 빈 응답 차단 + 단계별 반복 한도 설정<br>② 승인 반려 시 피드백 입력 및 지정 단계 회귀(`on_reject` / `exit` 실패 시 재수정 루프)<br>③ 웜 컨테이너 풀(실행 단위 컨테이너 유지) + 스택별 의존성 이미지 빌더 → 비-Node 스택 실검증<br>④ `NEXUS_PACE_MS` 시뮬레이션 전용화, 체크포인트 롤백 기능 구현, 프로젝트별 `MemoryStore` 스코핑<br>⑤ `tracing` 도입 + `EngineCall` 토큰/프롬프트 크기 기록 + 실행 통계 대시보드 |
| **Phase 4**<br>(지속) | **모듈화·CI·제품 완성도** | ① `chat.rs`·`Studio.tsx`·`nexus-server/src/lib.rs` 책임 분리 및 `engine.rs`↔`chat.rs` 액션 루프 단일화<br>② `.github/workflows/ci.yml` 구축 + `nexus-server` Axum 통합 테스트 + `studio` `runState.ts` 단위 테스트<br>③ `scripts/verify-*.mjs` 크로스플랫폼 경로·Playwright 의존성 정리<br>④ 모달 포커스 트랩·ARIA 탭리스트·에러 배너 닫기 등 접근성 완성 |

---

> [!TIP]
> **가장 투자 대비 효과가 큰 첫 3가지**:
> 1. **Phase 1 보안 패치 묶음**(`guardrails.rs`, `hooks.rs`, `chat.rs:1174`, `repo.rs`, 로컬 API 미들웨어) — 프로젝트의 핵심 정체성인 "하네스 안전성"을 실제로 완성합니다.
> 2. **자가 수정 우회 + `resumeSop` SSE 멈춤 + 대화형 `stop()` 수정** — 실사용 시 가장 체감되는 신뢰성 버그 3종을 즉시 제거합니다.
> 3. **CI 워크플로 + 서버/프론트 단위 테스트 추가** — 이후 대규모 리팩터링(`chat.rs`, `Studio.tsx`)과 보안 회귀를 안전하게 방어합니다.
