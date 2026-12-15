'use client';

import { useListTodos } from '../api/generated';

export function TodoList() {
  const { data, isPending, isError } = useListTodos();
  if (isPending) return <p>불러오는 중</p>;
  if (isError) return <p>불러오지 못했습니다</p>;
  return (
    <ul>
      {data.data.map((todo) => (
        <li key={todo.id}>{todo.title}</li>
      ))}
    </ul>
  );
}
