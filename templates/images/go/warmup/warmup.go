// 이미지를 만들 때 받아 둔 모듈이 실제로 빌드되는지 확인하는 작은 코드. 이미지에는 남지 않는다.
package warmup

import (
	"context"
	"database/sql"
	"net/http"

	"github.com/gin-gonic/gin"
	"github.com/go-chi/chi/v5"
	"github.com/google/go-cmp/cmp"
	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/spf13/cobra"
	"golang.org/x/sync/errgroup"
	"gopkg.in/yaml.v3"
	_ "modernc.org/sqlite"
)

// Router 는 chi 로 만든 상태 확인 라우터다.
func Router() http.Handler {
	r := chi.NewRouter()
	r.Get("/health", func(w http.ResponseWriter, _ *http.Request) { _, _ = w.Write([]byte("ok")) })
	return r
}

// Gin 은 gin 으로 만든 같은 라우터다.
func Gin() *gin.Engine {
	gin.SetMode(gin.ReleaseMode)
	e := gin.New()
	e.GET("/health", func(c *gin.Context) { c.String(http.StatusOK, "ok") })
	return e
}

// Touch 는 나머지 모듈을 빌드에 포함시킨다.
func Touch(ctx context.Context) error {
	_ = uuid.NewString()
	_ = cmp.Equal(1, 1)
	_ = &cobra.Command{Use: "warmup"}
	_, _ = yaml.Marshal(map[string]int{"a": 1})
	_ = pgx.ErrNoRows
	db, err := sql.Open("sqlite", ":memory:")
	if err != nil {
		return err
	}
	defer db.Close()
	g, ctx := errgroup.WithContext(ctx)
	g.Go(func() error { return db.PingContext(ctx) })
	return g.Wait()
}
