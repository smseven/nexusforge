---
name: fastapi-async
description: FastAPI 비동기 API 작성 규칙
stack: python
---
# FastAPI

- 입출력 모델은 Pydantic 으로 선언하고 라우터에서 dict 를 직접 다루지 않는다.
- I/O 는 모두 async. 블로킹 호출은 스레드 풀로 보낸다.
- `ruff check` 와 `pytest -q` 통과가 완료 기준이다.
