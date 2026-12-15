import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';

import { App } from './App';

test('버튼을 누르면 Rust 명령의 답을 보여 준다', async () => {
  render(<App greet={async (name) => `안녕하세요, ${name}`} />);
  await userEvent.click(screen.getByRole('button'));
  expect(await screen.findByText('안녕하세요, Tauri')).toBeInTheDocument();
});
