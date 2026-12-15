// 이미지에 미리 받아 둘 모듈. 여기 적은 모듈만 네트워크 없이 쓸 수 있다.
// 바꾸면 templates/harness/go.toml 의 packages 도 함께 고친다.
module warmup

go 1.27

require (
	github.com/gin-gonic/gin v1.12.0
	github.com/go-chi/chi/v5 v5.5.0
	github.com/google/go-cmp v0.7.0
	github.com/google/uuid v1.6.0
	github.com/jackc/pgx/v5 v5.13.0
	github.com/spf13/cobra v1.10.2
	github.com/stretchr/testify v1.12.1
	golang.org/x/sync v0.25.0
	gopkg.in/yaml.v3 v3.0.1
	modernc.org/sqlite v1.64.0
)
