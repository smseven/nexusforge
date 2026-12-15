---
name: Java (Spring Boot · Gradle)
description: Spring Boot 4 와 Gradle. 컴파일과 테스트, JaCoCo 줄 커버리지 70%.
harness: spring-boot
---

## Design stack
- 언어: Java 21. 프레임워크: Spring Boot 4.1.3. 빌드: Gradle(`gradle` 명령. 래퍼 `gradlew` 는 샌드박스에서 쓸 수 없다).
- 빌드 스크립트: `build.gradle.kts`(또는 `build.gradle`). 플러그인은 `org.springframework.boot` 4.1.3 과 `io.spring.dependency-management` 1.1.7, 저장소는 `mavenCentral()` 만.
- 테스트: JUnit 5 와 AssertJ. 완료 전에 `gradle test jacocoTestReport` 로 줄 커버리지 70% 이상.
- 검증: 파일을 쓸 때마다 `gradle compileJava compileTestJava`.
- 의존성: 샌드박스 이미지에 받아 둔 스타터만 쓴다(webmvc, validation, data-jpa, actuator, h2, test). 시험 DB 는 H2.
- 운영 프로필 설정 파일(`application-prod.*`)은 하네스가 보호한다. 읽거나 고치지 않는다.

## Coding convention
- 이름: 클래스는 PascalCase, 메서드와 변수는 camelCase, 상수는 UPPER_SNAKE_CASE. 패키지는 소문자.
- 패키지는 기능(도메인) 단위로 나누고, 그 안에서 `api`, `domain`, `infra` 로 나눈다.
- 컨트롤러는 얇게 유지한다. 요청 검증과 응답 변환만 하고, 규칙은 도메인과 서비스에 둔다.
- 의존성은 생성자 주입만 쓴다. 필드 주입(`@Autowired` 필드)을 쓰지 않는다.
- 요청·응답 DTO 는 `record` 로 만들고, 엔티티를 API 로 그대로 내보내지 않는다.
- 입력 검증은 Bean Validation 애너테이션으로 경계에서 한다.
- 트랜잭션은 서비스 메서드에 건다. 조회 전용은 `readOnly = true`.
- 예외는 의미 있는 사용자 정의 예외로 던지고, HTTP 응답으로 바꾸는 일은 `@RestControllerAdvice` 한 곳에서 한다.
- `null` 을 돌려주지 않는다. 없을 수 있으면 `Optional` 을 쓴다.
- 설정과 비밀값은 환경 변수나 외부 설정으로 받는다. 코드와 저장소에 적지 않는다.
- 테스트: 도메인은 스프링 없이 단위 테스트, API 는 대표 흐름(성공, 검증 실패, 없음)을 검증한다.
