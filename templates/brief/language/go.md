---
name: Go
description: Go 모듈, go vet 통과, go test 커버리지 80%.
harness: go
---

## Design stack
- 언어: Go 1.27. 표준 라이브러리를 먼저 쓰고, 라우터는 chi(또는 gin), 테스트 보조는 testify.
- 검증: 파일을 쓸 때마다 `go vet ./...`, 완료 전에 `go test -coverprofile` 로 문장 커버리지 80% 이상.
- 의존성: 샌드박스 이미지에 받아 둔 모듈만 쓴다. import 를 적고 `go mod tidy` 를 돌리면 받아 둔 버전으로 채워진다.
- 데이터베이스가 필요하면 시험은 modernc.org/sqlite(순수 Go, CGO 없음), 운영은 pgx 를 쓴다.

## Coding convention
- 이름: 공개 식별자는 PascalCase, 비공개는 camelCase. 패키지 이름은 짧은 소문자 한 낱말, 반복하지 않는다(`user.User` 대신 `user.Profile`).
- 오류는 마지막 반환값으로 돌려주고, 감쌀 때 `fmt.Errorf("...: %w", err)` 로 원인을 남긴다. `panic` 을 쓰지 않는다.
- 비교가 필요한 오류는 `errors.Is` / `errors.As` 로 판별할 수 있게 센티널 오류나 오류 타입으로 만든다.
- `context.Context` 는 첫 인자로 받고 구조체에 저장하지 않는다. 요청 처리와 외부 호출에 시간 제한을 건다.
- 인터페이스는 쓰는 쪽 패키지에 작게 정의한다. 구현 쪽에서 미리 큰 인터페이스를 만들지 않는다.
- 고루틴은 끝나는 시점이 분명해야 한다. `errgroup` 으로 묶고, 공유 상태는 채널이나 뮤텍스로 보호한다.
- 포맷은 `gofmt`. 전역 변수와 `init()` 에 상태를 두지 않는다.
- 테스트: 같은 패키지의 `_test.go`, 표 기반 테스트(`[]struct{ name ... }`)와 `t.Run`. HTTP 는 `httptest` 로 검증한다.
