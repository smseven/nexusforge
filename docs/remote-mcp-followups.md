# 원격 접속(MCP + OAuth 2.1) 후속 과제

2026-12-17 에 `27ca8b8` 로 `main` 에 병합한 원격 접속 기능에서 알고도 남긴 일을 적는다.
설계는 [2026-12-15-remote-mcp-oauth-design.md](superpowers/specs/2026-12-15-remote-mcp-oauth-design.md)에 있다.
고친 항목은 이 문서에서 지운다. 코드 위치는 함수 이름으로 찾는다.

- 병합 시점(`27ca8b8`)의 검증: `cargo test --workspace` 414개 통과, clippy, Studio 빌드, `verify-repo`·`verify-remote`·`verify-roadmap` 통과(Windows, Docker).
- 같은 날 `65fadc6` 에서 후속 과제 일곱 건을 고쳤다(425개 통과, `verify-studio` 까지 통과). 병합 뒤의 리뷰에서 덜 막힌 것으로 나온
  세 건(체크포인트 되돌리기, 하네스 커밋 기록과 올리기, "VS Code 로 열기" 검사)은 `remote-followups-2` 브랜치에서 고쳤다.
  2026-12-18 검증: `cargo test --workspace` 433개 통과, clippy, Studio 빌드, `verify-repo`·`verify-remote`·`verify-roadmap`·`verify-studio`
  통과(Windows, Docker).

- 2026-12-23 에 그 수정을 따로 리뷰해 실제 git 으로 재현한 것을 더 막았다: 되돌리기가 서브모듈 자리에 놓인 파일을 지우는 것,
  Windows 에서 디렉터리 연결(junction) 너머의 파일을 지우거나 그 너머에 폴더를 만드는 것, 작업 폴더의 HEAD 가 브랜치를
  가리킬 때 커밋이 풀리지 않는 거절로 도는 것, 안내한 `update-ref` 가 소유자의 브랜치를 따라가 옮길 수 있는 것(`--no-deref`).

## 켜기 전에 사람이 확인할 것

- [ ] 실제 공개 HTTPS 주소에서 Claude, Codex 등 쓸 클라이언트의 커스텀 커넥터로 연결한다. 로컬 주소에서만 시험했다.
- [ ] 팀원이 이 PC 에 로그인된 구독 계정의 엔진을 쓰는 것을 구독 약관이 허용하는지 확인한다.
- 2026-12-18 에 Linux(WSL2 Ubuntu 22.04, git 2.34, Node 22.14, Docker Desktop 의 WSL 연동)에서
  `cargo test --workspace --exclude nexusforge-desktop` 를 돌렸다. UTF-8 이 아닌 이름 시험
  (`a_repository_whose_name_is_not_utf8_is_refused_not_staged`)은 통과했다. 이때 찾은 것:
  - Linux 에서는 샌드박스 컨테이너가 작업 폴더에 쓰지 못했다. 권한을 모두 버린 root 는 다른 사용자 소유인 폴더에 쓸 수 없다.
    이제 Unix 에서는 작업 폴더의 주인(uid:gid)으로 띄운다(`sandbox.rs` 의 `user_args`). 명령, 다시 쓰는 컨테이너, 미리보기가 같다.
  - 시험 두 개(`repo_env`, `stale_and_repeated_approval_forms_are_refused`)가 git 버전과 부하에 따라 실패해 고쳤다.
  - `expo-react-native` 프리셋의 TypeScript 검사는 Node 22.14 처럼 오래된 Node 의 오류 형식에서 줄 번호를 1 로 읽는다.
    샌드박스 이미지(node 24)와 Node 22.22 는 맞다. 호스트 실행에서만 생긴다.
- [ ] 서버를 Linux 에 둔다면 그 PC 에서 더 확인한다: Docker Desktop 이 아닌 Docker Engine 에서의 샌드박스, 스택 이미지(`verify-images`)를
  root 가 아닌 사용자로 돌리기, `verify-*` 스크립트(서버 실행 파일과 Chrome 은 이제 운영체제에 맞게 찾지만 Linux 에서 돌려 보지는 않았다), 데스크톱 앱 빌드(webkit2gtk 필요).

## 1순위: 확인과 보강

- [ ] Studio 에서 "VS Code 로 열기"를 눌러 안내와 경고, 확인 뒤 실제로 열리는지 사람이 본다. 여는 부분은 자동 테스트가 없다.
- **저장소를 연결하지 않은 실행의 되돌리기가 중간에 실패할 수 있다.** 파일 자리를 폴더가 차지하고 있으면 지운 뒤 복사하다가 멈춘다
  (`checkpoint.rs` 의 `restore`). 오류로 알린다. 코드를 읽고 찾았다.
- **링크를 다루는 되돌리기 시험 일부는 권한이 없으면 건너뛴다.** 심볼릭 링크만 쓰는 시험
  (`restore_over_a_link_where_a_folder_of_several_files_was_never_looks_through_it`)은 이 PC 에서 `SKIPPED` 였다.
  디렉터리 연결을 쓰는 시험(`restore_never_deletes_through_a_link_added_after_the_checkpoint` 등)은 권한 없이 돈다.
- **커밋 직후 기록 전에 서버가 죽으면** 그 실행의 올리기는 소유자가 결과 브랜치를 정리할 때까지 거절된다. 잘못 올라가지는 않는다.

## 2순위: 불편한 것

- **되돌리기 취소가 거절될 수 있다.** 새 폴더가 체크포인트 뒤에 git 저장소가 되면 "되돌리기 전" 체크포인트로 돌아가는 것이 거절된다. 잃는 것은 없고,
  안쪽 `.git` 을 옮기면 된다.
- **새 폴더가 변경 목록에서 빠질 수 있다.** UTF-8 이 아닌 이름 때문에 인덱스를 다시 만들 때(`readable_index`), 안에서 `git init` 을 한
  커밋 전 폴더가 목록과 커밋에서 안내 없이 빠진다. 파일은 남는다.
- **`worktree.useRelativePaths=true` 면 저장소를 연결하지 못한다.** git 2.48 이상에서 켰을 때이고 기본값은 꺼짐이다. `admin_points_to` 가 상대 경로를
  서버의 작업 폴더 기준으로 읽는다. 코드를 읽고 찾았다.
- **바쁜 서버에서 로그인이 503 으로 답할 수 있다.** 해시 자리를 3초(`HASH_WAIT`)만 기다린다. 다시 시도하면 된다.
- **파일이 많은 저장소에서 변경 보기가 조금 느려졌다.** 파일 2만 개에서 약 2.0초가 2.2초가 됐다. 10만 개 이상은 재지 않았다.
- **로그인·동의 페이지의 문구를 앱이 바꿀 수 없다.** 설계서 5절은 바꿀 수 있어야 한다고 적었다(`crates/authgate/src/pages.rs`).

## 테스트 보강

- 관리자의 초기화와 팀원의 요청이 실제 HTTP 에서 겹치는 테스트가 없다. 내부 함수 테스트와 잠금 순서 분석으로만 확인했다.
- `commit_as` 가 새 gitlink 를 거절하는 것은 손으로 만든 트리로만 시험했다.
- `run.json` 을 남기지 못한 원격 실행을 시작하지 않는 것은 단위 테스트로만 확인했다.

## 일부러 이렇게 정한 것

버그로 보고 되돌리지 않는다. 바꾸려면 이유를 함께 본다.

- "VS Code 로 열기"의 저장소 검사는 여는 순간에만 한다. 에이전트는 그 뒤에도 폴더를 바꿀 수 있다. VS Code 의 git 기능은 신뢰하지 않은
  폴더에서는 돌지 않으므로, 경고가 없어도 언제나 "신뢰하지 않음"으로 연다.
- 호스트 실행 설정의 원격 시작은 `allow_host_runtime = true` 없이는 거절한다.
- 소유자가 올리지 않은 커밋 위에서 시작한 실행은 올리기를 거절한다. 소유자가 먼저 push 하거나 fetch 한다.
- 갱신 토큰은 처음 로그인한 때부터 30일이고, 갱신해도 늘어나지 않는다.
- 승인을 기다리는 실행과 재작업도 동시 실행 한도에 든다.
- 추적하는 파일이 있는 폴더는 안에 `.git` 이 있어도 보통 폴더로 보고 파일을 커밋한다. 추적하지 않는 안쪽 저장소는 커밋하지 않는다.
- 계정마다 지우지 않은 원격 실행은 `max_stored_runs`(기본 50)개까지다. 0 이면 원격 시작을 모두 거절한다.
- 해시 자리 넷 가운데 하나는 관리 함수 몫이다. 로그인 요청은 세 자리만 쓴다.
- 이름이 UTF-8 이 아닌 파일이 있으면 변경 보기, 체크포인트, 커밋을 거절한다.
