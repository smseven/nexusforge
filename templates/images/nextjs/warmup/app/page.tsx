import { Counter } from '../components/Counter';
import { TodoList } from '../components/TodoList';

export default function Page() {
  return (
    <main>
      <Counter start={1} />
      <TodoList />
    </main>
  );
}
