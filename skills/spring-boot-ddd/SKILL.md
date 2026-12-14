---
name: spring-boot-ddd
description: Spring Boot 도메인 설계와 JPA 사용 규칙
stack: java
---
# Spring Boot (DDD)

- 패키지는 api / domain / infra 로 나누고 의존은 domain 을 향한다.
- 컨트롤러는 요청 변환만, 트랜잭션 경계는 애플리케이션 서비스에 둔다.
- 조회는 필요한 연관만 fetch 한다. N+1 은 테스트로 잡는다.
- 저장소 지침(AGENTS.md)에 패키지·명명 규칙이 있으면 그것이 이 스킬보다 우선한다.

규칙 전문(번호가 붙은 MUST/SHOULD)은 `references/backend-rules.md` 에 있다. 구현이나 리뷰를 시작하기 전에 읽고,
리뷰에서 지적할 때는 그 번호를 rule 로 적는다.
