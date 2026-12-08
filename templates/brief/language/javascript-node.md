---
name: JavaScript (Node.js, 의존성 없음)
description: 외부 패키지 없이 Node.js 내장 기능과 ES 모듈만 쓴다.
harness: node
---

## Design stack
- 언어와 런타임: JavaScript ES 모듈(`.mjs`), Node.js 24.
- 외부 패키지를 쓰지 않는다. 샌드박스는 네트워크가 막혀 있어 설치할 수 없다.
- 테스트: `node:test` 와 `node:assert/strict`. 실행은 `node --test`.
- 검증: 파일을 쓸 때마다 `node --check`, 완료 전에 테스트와 커버리지(`node --test --experimental-test-coverage`).

## Coding convention
- 이름: 변수와 함수는 camelCase, 클래스는 PascalCase, 상수는 UPPER_SNAKE_CASE. 파일 이름은 kebab-case.
- `const` 를 기본으로 쓰고, 다시 대입할 때만 `let` 을 쓴다. `var` 는 쓰지 않는다.
- 내보내기는 이름 있는 내보내기(`export function …`)만 쓴다. 기본 내보내기는 쓰지 않는다.
- 함수는 한 가지 일만 한다. 입력을 바꾸지 않고 새 값을 돌려준다.
- 잘못된 인자는 `TypeError` 나 `RangeError` 로 알린다. 오류를 삼키거나 `null` 로 바꿔 돌려주지 않는다.
- 비교는 `===` 만 쓴다. 숫자는 `Number.isFinite` 로 확인한다.
- 비동기는 `async`/`await` 를 쓰고, 기다리지 않는 프로미스를 남기지 않는다.
- 테스트 파일은 대상 옆에 `<이름>.test.mjs` 로 둔다. 테스트 이름은 "무엇을 하면 어떻게 된다"로 쓴다.
- 주석은 왜 그렇게 했는지만 적는다. 코드가 하는 일을 되풀이하지 않는다.
- 비밀값은 코드에 적지 않고 환경 변수에서 읽는다.
