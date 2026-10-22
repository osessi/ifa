// @vitest-environment jsdom
import { cleanup, render } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({ listen: vi.fn(async () => () => undefined) }),
}));
vi.stubGlobal(
  'ResizeObserver',
  class {
    observe() {}
    disconnect() {}
  },
);

const { ConfirmBox } = await import('./Bubble');

afterEach(cleanup);

describe('confirm card', () => {
  it('confirm_summary_is_plain_text_and_never_cut', () => {
    // A right-to-left override would make « fdp.exe » read « exe.pdf »; the summary is shown whole.
    const long = 'x'.repeat(600);
    const summary = `Ouvrir ‮fdp.exe‬ <img src=x onerror=1>​ ${long}`;
    const card = { requestId: 'r1', tool: 'open', summary, risk: 'external' as const, untrusted: true, expiresAt: Date.now() + 60_000 };
    const { container } = render(<ConfirmBox card={card} preview={null} inputBusy={false} onLost={() => undefined} />);
    const shown = container.querySelector('.confirm-summary bdi')!;
    expect(shown.getAttribute('dir')).toBe('auto');
    expect(shown.textContent).toBe(`Ouvrir fdp.exe <img src=x onerror=1> ${long}`);
    expect(container.querySelector('img')).toBeNull();
  });
});
