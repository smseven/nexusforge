---
name: spring-boot-ddd
description: Spring Boot 도메인 설계와 JPA 사용 규칙, 샌드박스 이미지에서 Gradle 로 빌드·테스트하는 법
stack: java
---
# Spring Boot (DDD)

- 패키지는 api / domain / infra 로 나누고 의존은 domain 을 향한다.
- 컨트롤러는 요청 변환만, 트랜잭션 경계는 애플리케이션 서비스에 둔다.
- 조회는 필요한 연관만 fetch 한다. N+1 은 테스트로 잡는다.
- 저장소 지침(AGENTS.md)에 패키지·명명 규칙이 있으면 그것이 이 스킬보다 우선한다.

규칙 전문(번호가 붙은 MUST/SHOULD)은 `references/backend-rules.md` 에 있다. 구현이나 리뷰를 시작하기 전에 읽고,
리뷰에서 지적할 때는 그 번호를 rule 로 적는다.

## 샌드박스 이미지(nexusforge/spring-boot:1)에서

- 빌드는 `gradle` 명령이다. Gradle 래퍼(`gradlew`, `gradle/wrapper/`)는 배포판을 내려받아야 해서 쓸 수 없으니 만들지 않는다.
- `gradle` 은 항상 오프라인으로 돈다. 받아 둔 것만 쓴다: 플러그인 `org.springframework.boot` **4.1.3**(버전 그대로), `io.spring.dependency-management` 1.1.7, 저장소는 `mavenCentral()` 하나.
- 받아 둔 스타터: webmvc(또는 web), validation, data-jpa, actuator, h2(runtimeOnly), test, webmvc-test, data-jpa-test, 그리고 `junit-platform-launcher`(testRuntimeOnly).
- JaCoCo 는 이미지가 붙인다. 빌드 스크립트에 jacoco 를 적지 않아도 `gradle test jacocoTestReport` 와 `nexus-coverage` 로 줄 커버리지가 나온다. `main()` 은 얇게 둔다.
- 첫 `gradle` 명령은 빌드 스크립트를 컴파일해 2분 안팎 걸린다. 이후는 빠르다. `build/`, `.gradle/`, `.cache/` 는 빌드 캐시라 작업 결과에 들어가지 않는다.

`settings.gradle.kts`: `rootProject.name = "app"`

`build.gradle.kts`:
```kotlin
plugins {
    java
    id("org.springframework.boot") version "4.1.3"
    id("io.spring.dependency-management") version "1.1.7"
}

java { toolchain { languageVersion = JavaLanguageVersion.of(21) } }

repositories { mavenCentral() }

dependencies {
    implementation("org.springframework.boot:spring-boot-starter-webmvc")
    implementation("org.springframework.boot:spring-boot-starter-validation")
    testImplementation("org.springframework.boot:spring-boot-starter-test")
    testRuntimeOnly("org.junit.platform:junit-platform-launcher")
}

tasks.withType<Test> { useJUnitPlatform() }
```
