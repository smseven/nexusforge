---
name: Python (FastAPI)
description: FastAPI 와 Pydantic, ruff, mypy, pytest.
harness: python-fastapi
---

## Design stack
- 언어: Python 3.13, 타입 힌트 필수. 프레임워크: FastAPI, 입출력 모델은 Pydantic.
- 린트: ruff. 타입 검사: mypy. 테스트: pytest 와 pytest-cov. 완료 전에 `pytest -q --cov`.
- 검증: 파일을 쓸 때마다 `ruff check` 와 `mypy`.
- 전제: ruff, mypy, pytest-cov 와 의존성이 컨테이너 이미지에 이미 설치돼 있어야 한다. 샌드박스 안에서는 `pip install` 을 할 수 없다.

## Coding convention
- 이름: 함수와 변수는 snake_case, 클래스는 PascalCase, 상수는 UPPER_SNAKE_CASE.
- 모든 함수의 인자와 반환값에 타입 힌트를 단다. `Any` 는 쓰지 않는다.
- 요청과 응답은 Pydantic 모델로 선언한다. 라우터에서 `dict` 를 직접 다루지 않는다.
- 라우터는 얇게 유지한다. 규칙은 서비스와 도메인 함수에 두고, 의존성은 `Depends` 로 주입한다.
- I/O 는 `async` 로 한다. 블로킹 호출은 스레드 풀로 보낸다.
- 오류는 구체적인 예외로 던지고, HTTP 상태 코드로 바꾸는 일은 한 곳(예외 핸들러)에서 한다. 맨 `except:` 를 쓰지 않는다.
- 가변 기본 인자(`def f(x=[])`)를 쓰지 않는다.
- 설정과 비밀값은 환경 변수에서 읽는다(설정 모델 하나로 모은다).
- 테스트: `tests/` 아래 `test_<대상>.py`. 고정 준비물은 fixture 로 둔다. 성공, 검증 실패, 없음, 권한 경우를 모두 다룬다.
- 문서 문자열은 공개 함수에 한 줄 요약으로 쓴다.
