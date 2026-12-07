---
name: spring-boot-ddd
description: Spring Boot 도메인 설계와 JPA 사용 규칙
stack: java
---
# Spring Boot (DDD)

- 패키지는 api / domain / infra 로 나누고 의존은 domain 을 향한다.
- 컨트롤러는 요청 변환만, 트랜잭션 경계는 애플리케이션 서비스에 둔다.
- 조회는 필요한 연관만 fetch 한다. N+1 은 테스트로 잡는다.
