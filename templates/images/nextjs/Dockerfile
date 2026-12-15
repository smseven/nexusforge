# NexusForge 샌드박스 이미지: React · Next.js
# 빌드할 때만 네트워크를 쓴다. 패키지는 파일시스템 루트의 /node_modules 에 설치한다.
# Node 는 모듈을 찾을 때 상위 폴더로 올라가므로, /workspace 의 프로젝트는 자기 node_modules 없이도 여기서 찾는다.
FROM node:24-alpine

ENV NEXT_TELEMETRY_DISABLED=1 \
    PATH=/node_modules/.bin:$PATH

WORKDIR /opt/web
COPY nextjs/package.json ./
RUN npm install --no-audit --no-fund \
 && mv node_modules /node_modules \
 && rm -rf /root/.npm /opt/web

# next build·dev 는 webpack 으로 돌린다(Turbopack 은 /node_modules 를 읽지 않는다).
# .bin/next 는 실제 실행 파일을 가리키는 링크라, 그 위에 복사하면 원본을 덮어쓴다. 링크를 바꿔 건다.
COPY nextjs/next-webpack /usr/local/lib/nexus/next
RUN chmod 0755 /usr/local/lib/nexus/next \
 && rm /node_modules/.bin/next \
 && ln -s /usr/local/lib/nexus/next /node_modules/.bin/next

# 받아 둔 패키지만으로 타입 검사, 테스트, 빌드, orval 코드 생성이 되는지 확인한다.
COPY nextjs/warmup /opt/check
RUN cd /opt/check \
 && orval \
 && tsc --noEmit \
 && CI=true vitest run --coverage \
 && next build \
 && rm -rf /opt/check

COPY common/nexus-entry /usr/local/bin/nexus-entry
RUN chmod 0755 /usr/local/bin/nexus-entry

WORKDIR /
# 색 코드를 끄고(진단을 읽기 쉽게), 감시 모드 없이 한 번만 돌게 한다.
ENV CI=true \
    NO_COLOR=1 \
    FORCE_COLOR=0 \
    VITE_CONFIG_NATIVE_IGNORE_WARNING=true \
    NEXUS_MAKE_DIRS="node_modules" \
    NEXUS_CACHE_DIRS=".next coverage node_modules"
ENTRYPOINT ["/usr/local/bin/nexus-entry"]
CMD ["sh"]
