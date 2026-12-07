---
name: nextjs-app-router
description: Next.js App Router 화면과 서버 컴포넌트 작성 규칙
stack: typescript
---
# Next.js App Router

- 기본은 서버 컴포넌트. 상태나 이벤트가 필요한 잎 컴포넌트만 `'use client'`.
- 데이터는 서버에서 읽고, 클라이언트로는 필요한 필드만 넘긴다.
- 수정 후 `tsc --noEmit` 통과가 완료 기준이다.
