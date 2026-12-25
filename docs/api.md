# 로컬 API

[README](../README.md) 에서 옮겨 온 상세 설명이다.

| 메서드·경로 | 내용 |
| --- | --- |
| `GET /api/bootstrap` | SOP·스킬·엔진·하네스·프리셋·브리프 템플릿 목록 |
| `GET /api/runs` | 지난 실행 목록(최근 300개와 고정한 실행). `pinned` 는 고정 여부. 실행마다 종류, 제목, 상태, 저장소와 결과 브랜치, 커밋 수, `live`(이어서 쓸 수 있는지: 서버가 기억하고 있거나 실행 설정 스냅샷으로 되살릴 수 있다) |
| `POST /api/runs` | SOP 실행 시작. `{ sopId, goal, harnessToml?, engine?, model?, repoPath?, referencePath?, skipSteps?, attachments? }`. `engine` 을 생략하면 시뮬레이션(이때 `attachments` 를 주면 400). `repoPath` 를 주면 그 git 저장소를 작업 폴더로 가져온다. `skipSteps` 는 이번 실행에서 뺄 단계 id 로, SOP 에 `optional: true` 로 적힌 단계만 뺄 수 있다(아니면 400). `attachments` 는 목표에 붙인 자료(`[{ name, data }]`, base64) |
| `POST /api/runs/{id}/restore` | 작업 폴더를 체크포인트로 되돌린다. `{ seq }`(그 `checkpoint.saved` 의 번호). 되돌리기 직전 상태를 먼저 체크포인트로 남긴다. 진행 중이면 409. SOP 실행은 멈춤이 되고 재개하면 그 단계 다음부터 다시 한다 |
| `POST /api/runs/{id}/chat` | 완료한 SOP 실행을 같은 작업 폴더에서 대화로 바꾼다. `{ engine, model? }`. 하네스는 SOP 때의 것, 브리프는 SOP 의 목표다. 완료하지 않았으면 409 |
| `GET /api/runs/{id}/review` | 대기 중인 승인의 검토 자료: 열어 볼 산출물(`files`)과, 앞서 반려했으면 그 뒤로 바뀐 내용(`rework`: 사유, diff) |
| `GET /api/runs/{id}/archive`, `POST /api/runs/{id}/export`, `POST /api/runs/{id}/open` | 작업 결과 꺼내기: ZIP 받기, `{ path }` 아래 새 폴더로 복사하기(덮어쓰지 않는다), `{ with: "folder" \| "editor" }` 로 탐색기·VS Code 에서 열기(편집기는 에이전트가 만들었을 수 있는 git 저장소가 있으면 409 와 `repositories`, 사람이 확인한 `confirmRepositories: true` 로만 연다) |
| `POST /api/runs/{id}/pin`, `GET /api/runs/uncommitted` | 실행 고정(`{ pinned }`, 고정한 실행은 지워지지 않는다), 커밋하지 않은 변경이 있는 실행과 그 파일 수 |
| `GET /api/runs/{id}/events` | 실행 이벤트 스트림(SSE). 대화 세션도 같은 경로. 이벤트마다 번호(`id:`)가 붙고, 다시 연결할 때 `Last-Event-ID` 를 보내면 그 뒤의 이벤트만 보낸다 |
| `POST /api/runs/{id}/approval` | 승인 게이트에 응답. `{ stepId, approved, reason? }`. `reason` 은 반려 사유(2,000자 이하)로, 재개하면 다시 할 단계의 에이전트에게 전달된다 |
| `POST /api/runs/{id}/stop` | 진행 중인 SOP 실행을 멈춘다. 진행 중이 아니거나 이미 요청했으면 409 |
| `POST /api/runs/{id}/resume` | 멈췄거나 실패한 SOP 실행을 끝내지 못한 단계부터 다시 시작한다. 서버를 다시 시작한 뒤에도 된다. 그런 실행이 아니면 409, 실행 설정 스냅샷이 없거나 그 엔진을 쓸 수 없으면 400 |
| `GET /api/runs/{id}/config` | 실행을 시작할 때 고정한 설정: 엔진, 모델, 적용한 하네스 전문, 설정 버전(`hash`). 스냅샷을 남기기 전에 만든 실행이면 404 |
| `GET /api/runs/{id}/files`, `GET /api/runs/{id}/file?path=` | 작업 폴더 파일 목록과 내용. 서버가 기억하지 못하는 실행이면 디스크의 기록에서 다시 연다(`events`, `changes`, `commit` 도 같다). 실행 설정 스냅샷이 있으면 이어서 쓸 수 있게 되살리고, 없으면 읽기 전용이다 |
| `POST /api/repo/inspect` | 연결하려는 저장소를 시작 전에 확인. `{ path }` → 가져올 커밋과 브랜치, 커밋되지 않은 변경 수, 감지한 스택과 맞는 하네스 프리셋. 아무것도 바꾸지 않는다. 저장소가 아니거나 하위 폴더면 400 |
| `GET /api/runs/{id}/attachment?name=` | 대화에 붙인 자료의 내용. 보관할 때 정한 이름으로만 읽는다. 글 파일은 `text/plain` 으로만 내보낸다 |
| `POST /api/folders` | 이 PC 의 폴더 둘러보기(폴더 고르는 창용). `{ path? }` → 그 폴더의 하위 폴더 이름과 git 저장소 여부, 상위 폴더, 드라이브, 홈. `path` 가 없으면 홈 폴더. 파일 이름과 내용은 돌려주지 않는다 |
| `POST /api/reference/check` | 참조 문서 폴더를 시작 전에 확인. `{ path, engine? }` → 항상 참조 수와 글자 수, 필요 시 참조 수, `항상` 폴더에서 옮겨질 문서와 제외될 문서의 이름과 이유. 내용은 돌려주지 않는다. 폴더가 없으면 400 |
| `GET /api/runs/{id}/changes` | 저장소를 연결한 실행에서 아직 커밋하지 않은 변경 파일과 diff, 그리고 새로 들어온 줄 가운데 시크릿으로 보이는 곳(`secrets`: 경로, 줄 번호, 종류. 값은 싣지 않는다). 저장소를 연결하지 않은 실행이면 400 |
| `POST /api/runs/{id}/commit` | 확인한 변경을 결과 브랜치에 커밋. `{ message, tree, secretsReviewed? }`. `tree` 는 `changes` 가 돌려준 값이고, 그 뒤에 작업 폴더가 바뀌었거나 에이전트가 작업 중이면 409. 변경에 시크릿으로 보이는 값이 있는데 `secretsReviewed` 가 없어도 409 |
| `POST /api/runs/{id}/delete` | 실행의 기록과 작업 폴더를 지운다. `{ discardChanges? }`. 진행 중이면 409. 저장소를 연결한 실행에 커밋하지 않은 변경이 있으면 `discardChanges` 없이는 409 와 함께 그 개수(`uncommitted`)를 돌려준다. 결과 브랜치는 지우지 않는다 |
| `GET /api/runs/{id}/preview`, `POST /api/runs/{id}/preview/start`, `POST /api/runs/{id}/preview/stop` | 미리보기: 하네스의 `[preview]` 설정(`configured`, `command`, `runtime`)과 서버 상태(`status`: `state`, `url`, `port`, `exitCode`, `message`, `log`), 개발 서버 띄우기·멈추기. 실행 설정 스냅샷의 하네스를 쓴다. 스냅샷이 없거나 `[preview] command` 가 없으면 띄우기는 400 이다. 실행을 지우면 함께 멈춘다 |
| `POST /api/chat`, `POST /api/chat/{id}/messages`, `POST /api/chat/{id}/stop` | 대화형 개발 세션 시작(`{ engine, harnessToml?, repoPath?, brief?, referencePath? }`. `referencePath` 는 참조 문서 폴더), 지시(`{ text, attachments?: [{ name, data }] }`, `data` 는 base64. 받을 수 없는 자료가 하나라도 있으면 400 이고 턴을 시작하지 않는다), 턴 중단. `brief` 는 대화 내내 프롬프트에 실리는 프로젝트 브리프 |
| `POST /api/sandbox/status`, `POST /api/sandbox/pull` | 샌드박스 준비 상태 확인, 이미지 받기 |
| `POST /api/brief/draft` | 프로젝트 설정의 AI 초안. `{ engine, model?, summary, prd, stack, architecture, convention, keep }` → `{ sections, harness }`. 엔진이 한 줄 요약을 읽고 네 항목을 쓰고, PRD 의 인수 조건에 ID 가 빠졌으면 하네스가 붙인다. `keep` 에 적은 항목(사용자가 고친 칸)은 엔진의 답과 상관없이 보낸 글을 그대로 돌려준다. `harness` 는 프리셋 목록에 있는 id 만. 아무것도 저장하지 않는다 |
| `POST /api/sandbox/status`, `POST /api/sandbox/pull` | 샌드박스 준비 상태 확인, 이미지 받기. 이미지가 `templates/images` 의 정의로 만드는 것이면 그 정의(`definition`), 만든 이미지가 지금 정의와 다른지(`outdated`), 진행 중인 이미지 만들기(`build`: 상태와 로그 마지막 줄들)도 알려 준다 |
| `POST /api/sandbox/build` | 하네스의 이미지를 `templates/images` 의 정의로 만들기 시작한다. `{ harnessToml? }`. 바로 돌아오고 진행은 `status` 의 `build` 로 본다. 정의가 없는 이미지면 400, 이미 만드는 중이면 409 |
| `POST /api/harness/detect`, `/generate`, `/save` | 하네스 생성기 |
| `GET /api/memory?run=\|repo=`, `POST /api/memory/{id}/delete`, `POST /api/memory/{id}/move` | 장기 메모리. 실행이나 저장소 경로를 주면 그 저장소의 메모(`scope: "repo"`)도 함께 준다. 지우기·옮기기는 `{ scope, run?, repo? }` |
| `POST /api/brief/number`, `/load`, `/save` | 프로젝트 브리프: 인수 조건에 ID 붙이기(`{ prd }`), 폴더의 `.nexus-brief.md` 읽기·쓰기(`{ path, brief, overwrite? }`, 내용이 다른 파일이 있으면 409 와 `exists`) |
| `POST /api/engines/{id}/check`, `POST /api/engines/{id}/models`, `/models/delete` | 엔진 점검(설치, 버전, 짧은 시험 호출, 시험 호출에서 CLI 가 쓴 모델 `model`·`modelListed`. `{ model }` 없이 점검했고 그 모델이 목록에 없으면 목록 맨 앞에 더하고 `addedModel` 로 알린다), `engines.toml` 에 모델 추가·삭제(`{ id, name, description? }`) |
| `GET /api/stats` | 실행 통계: 첫 검증 통과율, 자가 수정 성공률, 단계별 소요, 엔진 호출, 승인한 개선 제안의 전후. 시뮬레이션은 따로 센다 |
| `GET /api/insights`, `POST /api/insights/propose`, `POST /api/insights/proposals/{id}` | 개선 제안 집계·생성·승인/반려 |
| `GET /api/remote` | 원격 접속 상태(`enabled`, `publicUrl`, `mcpUrl`), 팀원, 연결(토큰 묶음), `remote.toml` 의 프로젝트(이 PC 의 경로 포함). 꺼져 있으면 켜지 못한 이유(`error`)와 `remote.toml` 예시(`example`) |
| `POST /api/remote/accounts`, `/accounts/{id}/password`, `/accounts/{id}/totp`, `/accounts/{id}/disabled`, `/accounts/{id}/role`, `/grants/{id}/revoke` | 팀원 추가(`{ id, name, email, role }` → 임시 비밀번호를 응답에 한 번만), 비밀번호 재설정(임시 비밀번호, 그 팀원의 연결은 끊긴다), OTP 초기화, 비활성화(`{ disabled }`), 역할(`{ role }`: `member`·`viewer`), 연결 끊기. 원격 접속이 꺼져 있으면 409. 로컬 라우터에만 있고 공개 포트에는 없다 |

모든 경로는 `Host` 가 `127.0.0.1`·`localhost`·`[::1]` 인 요청만 받는다. 브라우저가 `Origin` 을 붙여 보낸 요청은 이 서버 자신이나 개발용 Studio(`localhost:3000`)에서 온 것만 받는다. 다른 웹사이트가 자기 도메인을 127.0.0.1 로 가리키게 하거나(DNS rebinding) 본문 없는 POST 를 보내는(CSRF) 방법으로 이 API 를 부르지 못하게 하기 위해서다. 둘 다 403 이다.

Studio 의 페이지는 Content-Security-Policy 와 함께 나간다. 페이지가 실행하는 스크립트는 서버의 파일과 그 페이지에 원래 든 인라인 스크립트뿐이고, 연결은 이 서버로만, 프레임은 이 서버와 이 PC 의 미리보기 서버(127.0.0.1)로만 열린다. 데스크톱 앱의 창도 같은 정책을 받는다.
