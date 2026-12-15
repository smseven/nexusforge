---
name: go-service
description: Go 서비스 작성 규칙과 샌드박스 이미지에서 모듈·테스트·커버리지를 다루는 법
stack: go
---
# Go 서비스

- 오류는 마지막 반환값으로 돌려주고 `fmt.Errorf("...: %w", err)` 로 감싼다. `panic` 을 쓰지 않는다.
- `context.Context` 를 첫 인자로 받고, 고루틴은 `errgroup` 으로 끝나는 시점을 묶는다.
- 테스트는 표 기반(`t.Run`)으로, HTTP 는 `httptest` 로 검증한다.

## 샌드박스 이미지(nexusforge/go:1)에서

- 네트워크가 없다. 받아 둔 모듈만 쓴다(chi, gin, testify, uuid, cobra, yaml.v3, go-cmp, x/sync, pgx, modernc sqlite).
- `go.mod` 에는 `module` 과 `go 1.27` 만 쓰고, 코드에 import 를 적은 뒤 `go mod tidy` 를 돌리면 받아 둔 버전으로 `require` 와 `go.sum` 이 채워진다. 버전을 손으로 적지 않는다.
- 받아 두지 않은 모듈은 `reading file:///go/pkg/mod/cache/download/...: no such file` 로 실패한다. 표준 라이브러리나 받아 둔 모듈로 바꾼다.
- CGO 는 꺼져 있다(`CGO_ENABLED=0`). SQLite 는 `modernc.org/sqlite`(드라이버 이름 `"sqlite"`), `go test -race` 는 쓸 수 없다.
- 완료 검사는 `go test -coverprofile=.cache/cover.out ./... && go tool cover -func=.cache/cover.out` 의 `total:` 줄(문장 커버리지)이다. `main` 패키지의 `main()` 은 얇게 두고 로직은 테스트할 수 있는 패키지로 뺀다.
- `.cache/` 는 빌드 캐시라 작업 결과에 들어가지 않는다. 직접 쓰지 않는다.
