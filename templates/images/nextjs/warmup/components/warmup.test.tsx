import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { setupServer } from 'msw/node';

import { getTodoMock } from '../api/generated.msw';
import { Counter } from './Counter';
import { TodoList } from './TodoList';

const server = setupServer(...getTodoMock());
beforeAll(() => server.listen());
afterAll(() => server.close());

test('카운터는 누를 때마다 1씩 늘어난다', async () => {
  render(<Counter start={1} />);
  await userEvent.click(screen.getByRole('button'));
  expect(screen.getByRole('button')).toHaveTextContent('눌린 횟수 2');
});

test('할 일 목록은 orval 이 만든 MSW 목으로 그려진다', async () => {
  render(
    <QueryClientProvider client={new QueryClient()}>
      <TodoList />
    </QueryClientProvider>,
  );
  expect(await screen.findByRole('list')).toBeInTheDocument();
});
