# 명령줄(CLI)

화면 없이 터미널에서 쓰는 명령이다. 서버 실행 파일 `nexusforge` 의 하위 명령이고, 인자가 없으면 지금처럼 서버를 띄운다.
설계와 그렇게 정한 이유는 [설계 문서](superpowers/specs/2026-12-24-headless-cli-design.md)에 있다.

## 실행하는 법

`nexusforge` 는 설치되는 명령이 아니라 빌드 결과물이다. 저장소 폴더에서 빌드한 뒤 경로를 붙여 실행한다. 아래의 예시는
짧게 `nexusforge` 로만 적었다.

```sh
cargo build -p nexus-server

# Windows (PowerShell)
.\target\debug\nexusforge.exe sops

# macOS, Linux
./target/debug/nexusforge sops

# 빌드와 실행을 한 번에. `--` 뒤가 nexusforge 에 넘어가는 인자다.
cargo run -p nexus-server -- sops
```

- 이름만으로 쓰려면 `target/debug` 를 PATH 에 넣거나 실행 파일을 PATH 에 있는 폴더로 복사한다. 어느 폴더에서 실행하든
  콘텐츠(SOP, 스킬, `harness.toml`)는 `NEXUS_ROOT`(기본은 현재 폴더)에서 읽으므로, 저장소 밖에서 실행할 때는 `NEXUS_ROOT` 를
  저장소 폴더로 준다.
- PowerShell 에서는 `@` 로 시작하는 인자를 따옴표로 감싼다: `--goal '@goal.md'`. 감싸지 않으면 PowerShell 이 `@goal` 을
  변수 펼치기로 읽어 명령을 실행하기도 전에 오류를 낸다.
- 종료 코드는 실행 직후 PowerShell 에서는 `$LASTEXITCODE`, sh 에서는 `$?` 로 본다.

## 예시

```sh
nexusforge sops                    # SOP 목록과 뺄 수 있는 단계
nexusforge engines                 # 엔진 목록과 쓸 수 있는지
nexusforge engines check claude    # 엔진을 실제로 한 번 불러 점검한다

# SOP 실행. --engine 이 없으면 시뮬레이션이다.
nexusforge run --sop app-delivery --goal @goal.md --engine claude --skip code-review,test-review

nexusforge remote                  # 원격 접속 상태와 계정·연결 목록
nexusforge remote add kim --name "Kim" --email kim@example.com --role member
```

## 동작

- 명령은 로컬 API 의 클라이언트다. `PORT`(기본 4777)의 127.0.0.1 에서 서버를 찾아 요청한다. 데이터 폴더와 작업 폴더의
  파일을 직접 읽거나 쓰지 않는다.
- 서버가 떠 있으면 거기에 붙는다. 떠 있지 않으면 `sops`, `engines`, `run` 은 같은 포트에 서버를 띄워 쓰고, 끝나면 진행 중인
  일을 정리하고 끈다. `remote` 는 떠 있는 서버가 있어야 한다(계정과 세션을 그 서버가 들고 있다).
- `NEXUS_ROOT`, `NEXUS_DATA` 등 환경 변수는 서버를 띄울 때와 같다([README](../README.md)).

## run

| 옵션 | 내용 |
| --- | --- |
| `--sop <id>` | 실행할 SOP |
| `--goal <글>` 또는 `--goal @<파일>` | 목표. `@` 로 시작하면 그 파일의 내용 |
| `--engine <id>` | AI 엔진. 없으면 시뮬레이션 에이전트로 돌고 출력 첫 줄에 그렇게 적힌다 |
| `--model <id>` | 엔진의 모델(`engines.toml` 에 적힌 것) |
| `--repo <경로>` | 작업 대상인 기존 git 저장소 |
| `--skip <단계,단계>` | 뺄 단계. SOP 에 `optional` 로 적힌 단계만 뺄 수 있다 |
| `--harness <파일>` | 이 실행에만 쓸 하네스 설정(TOML) |
| `--json` | 이벤트를 JSON 한 줄씩 그대로 낸다(스크립트용) |

진행은 줄 단위로 표준 출력에 나온다. 끝난 상태는 종료 코드로 알 수 있다.

| 코드 | 뜻 |
| --- | --- |
| 0 | 완료 조건까지 끝났다 |
| 1 | 실패했다(이유를 출력한다) |
| 2 | 명령을 잘못 썼거나 서버에 닿지 못했다 |
| 3 | 사람의 승인이 필요해 멈췄다 |
| 4 | 멈췄다(Ctrl+C) |

### 승인

SOP 의 승인 게이트는 사람이 답한다.

- 터미널에서 직접 돌리면 승인 요청이 나왔을 때 `승인(y) / 반려(n)` 를 묻는다. 반려하면 사유를 적을 수 있다.
- 스크립트나 CI 처럼 사람이 없으면 묻지 않는다. 실행을 멈춤으로 남기고 종료 코드 3 으로 끝난다. Studio 의 지난 실행에서
  그 실행을 열어 재개하고 승인하면 이어 간다.
- 자동으로 승인하는 옵션은 없다.

## 없는 것

- 커밋, push, 실행 삭제, 체크포인트 되돌리기. 사람이 변경을 확인하고 요청하는 일이라 Studio 에서 한다.
- 대화형 개발. Studio 에서 한다.

## remote

| 명령 | 하는 일 |
| --- | --- |
| `remote` | 상태, 계정, 연결 목록 |
| `remote add <id> --name <이름> --email <주소> --role <member\|viewer>` | 계정 추가. 임시 비밀번호를 한 번 출력한다 |
| `remote reset-password <id>` | 비밀번호 초기화. 임시 비밀번호를 한 번 출력한다 |
| `remote reset-totp <id>` | OTP 초기화 |
| `remote disable <id>`, `remote enable <id>` | 비활성으로 바꾸거나 되돌린다 |
| `remote role <id> <member\|viewer>` | 역할 바꾸기 |
| `remote revoke <연결 id>` | 연결 끊기 |

임시 비밀번호는 표준 출력에 한 번만 나온다. 다시 볼 수 없으니 안전한 방법으로 전한다. 터미널 기록이나 CI 로그에 남지 않게
주의한다.
