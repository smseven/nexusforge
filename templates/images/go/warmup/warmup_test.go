package warmup

import (
	"context"
	"net/http/httptest"
	"testing"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
)

func TestRouters(t *testing.T) {
	rec := httptest.NewRecorder()
	Router().ServeHTTP(rec, httptest.NewRequest("GET", "/health", nil))
	assert.Equal(t, "ok", rec.Body.String())
	rec = httptest.NewRecorder()
	Gin().ServeHTTP(rec, httptest.NewRequest("GET", "/health", nil))
	assert.Equal(t, "ok", rec.Body.String())
	require.NoError(t, Touch(context.Background()))
}
