# NexusForge 샌드박스 이미지: Go
# 빌드할 때만 네트워크를 쓴다. 실행할 때는 받아 둔 모듈 캐시를 모듈 프록시로 쓴다(GOPROXY=file://...).
FROM golang:1.27-alpine

ENV CGO_ENABLED=0 \
    GOTOOLCHAIN=local \
    GOFLAGS=-mod=mod \
    GOMODCACHE=/go/pkg/mod

# 자주 쓰는 모듈을 모듈 캐시에 받아 두고, 받아 둔 것으로 빌드·테스트되는지 확인한다.
# 일부 모듈만 쓰는 프로젝트는 다른(더 낮은) 버전을 고를 수 있고(MVS), 가지치기된 그래프에는 그 버전이 안 나온다.
# 그래서 직접 의존성마다 그것 하나만 쓰는 임시 모듈을 만들어 그 그래프도 받아 둔다.
COPY go/warmup /opt/warmup
ENV GOCACHE=/tmp/gocache
RUN cd /opt/warmup \
 && go mod tidy \
 && go mod download all \
 && for m in $(go list -m -f '{{if and (not .Main) (not .Indirect)}}{{.Path}}@{{.Version}}{{end}}' all); do \
      rm -rf /tmp/one && mkdir /tmp/one && cd /tmp/one \
      && go mod init one > /dev/null 2>&1 && go get "$m" > /dev/null && go mod download all \
      && cd /opt/warmup || exit 1; \
    done \
 && rm -rf /tmp/one \
 && go vet ./... \
 && go test -cover ./... \
 && rm -rf /opt/warmup /tmp/gocache

COPY common/nexus-entry /usr/local/bin/nexus-entry
RUN chmod 0755 /usr/local/bin/nexus-entry

# 실행할 때는 받아 둔 모듈만 쓴다. 빌드 캐시는 명령 사이에 남도록 작업 폴더의 .cache 에 둔다.
ENV GOPROXY=file:///go/pkg/mod/cache/download \
    GOSUMDB=off \
    GOCACHE=/workspace/.cache/go-build \
    GOTMPDIR=/workspace/.cache/tmp \
    NEXUS_CACHE_DIRS=""
ENTRYPOINT ["/usr/local/bin/nexus-entry"]
CMD ["sh"]
