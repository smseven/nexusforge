---
name: node-module
description: 의존성 없는 Node.js ESM 모듈을 작성하는 규칙
stack: javascript
---
# Node.js 모듈

- 파일은 `.mjs`, 내보내기는 이름 있는 export 만 쓴다.
- 함수 하나는 한 가지 일만 한다. 입력은 함수 첫 줄에서 정규화한다.
- 수정 직후 `node --check` 가 자동 실행된다. 실패하면 진단의 파일·줄을 먼저 고친다.
