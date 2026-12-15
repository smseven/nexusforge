# NexusForge 샌드박스 이미지: Spring Boot (Gradle)
# 빌드할 때만 네트워크를 쓴다. 받아 둔 의존성은 Gradle 의 읽기 전용 의존성 캐시(GRADLE_RO_DEP_CACHE)로 쓴다.
FROM gradle:9.9.3-jdk21

COPY spring-boot/nexus.init.gradle /opt/nexus/nexus.init.gradle
COPY spring-boot/gradle-offline /usr/local/bin/gradle
COPY spring-boot/coverage-summary /usr/local/bin/nexus-coverage
RUN chmod 0755 /usr/local/bin/gradle /usr/local/bin/nexus-coverage

# 자주 쓰는 스타터와 플러그인을 받아 두고, 받아 둔 것만으로 다시 빌드되는지 확인한 뒤 읽기 전용 캐시로 옮긴다.
COPY spring-boot/warmup /opt/warmup
RUN cd /opt/warmup \
 && GRADLE_USER_HOME=/opt/gradle-home "$GRADLE_HOME/bin/gradle" --no-daemon --console=plain -I /opt/nexus/nexus.init.gradle build jacocoTestReport \
 && mkdir -p /opt/gradle-ro \
 && cp -r /opt/gradle-home/caches/modules-2 /opt/gradle-ro/ \
 && find /opt/gradle-ro -name '*.lock' -delete \
 && rm -f /opt/gradle-ro/modules-2/gc.properties \
 && rm -rf /opt/gradle-home build .gradle \
 && GRADLE_USER_HOME=/tmp/gradle-check GRADLE_RO_DEP_CACHE=/opt/gradle-ro gradle test jacocoTestReport \
 && nexus-coverage \
 && rm -rf /opt/warmup /tmp/gradle-check

COPY common/nexus-entry /usr/local/bin/nexus-entry
RUN chmod 0755 /usr/local/bin/nexus-entry

# 실행할 때의 Gradle 사용자 폴더(스크립트 컴파일 캐시 등)는 명령 사이에 남도록 작업 폴더의 .cache 에 둔다.
ENV GRADLE_USER_HOME=/workspace/.cache/gradle \
    GRADLE_RO_DEP_CACHE=/opt/gradle-ro \
    NEXUS_CACHE_DIRS="build .gradle .kotlin"
ENTRYPOINT ["/usr/local/bin/nexus-entry"]
CMD ["sh"]
