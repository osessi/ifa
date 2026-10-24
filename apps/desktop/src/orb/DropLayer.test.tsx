// @vitest-environment jsdom
import { act, cleanup, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';

const handlers = new Map<string, (e: { payload: unknown }) => void>();
vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({
    listen: vi.fn(async (name: string, cb: (e: { payload: unknown }) => void) => {
      handlers.set(name, cb);
      return () => undefined;
    }),
  }),
}));

const { DropLayer, useOrbDrop } = await import('./DropLayer');
const { createOrbInput } = await import('./Orb');

afterEach(cleanup);

const input = createOrbInput();
function Host() {
  const d = useOrbDrop(input);
  return (
    <div data-zone={d.zone ?? ''}>
      <DropLayer gift={d.gift} chip={d.chip} />
    </div>
  );
}

const send = (name: string, payload: unknown) => act(async () => handlers.get(name)?.({ payload }));

describe('orb drop layer', () => {
  it('drives the orb from the core and shows the gulp then the chip', async () => {
    const { container } = render(<Host />);
    await act(async () => undefined);
    await send('drag-file', { phase: 'started' });
    expect(input.drop).toBe('open');
    expect(container.firstElementChild?.getAttribute('data-zone')).toBe('open');
    await send('drop-zone', { phase: 'hover' });
    expect(input.drop).toBe('hover');
    await send('drop-zone', { phase: 'accepted', icon: 'javascript:alert(1)', x: 1e9, y: 'x' });
    expect(input.drop).toBe('accepted');
    // Not a PNG from the core: Ifa's own file glyph instead.
    expect(container.querySelector('.orb-gift img')).toBeNull();
    expect(container.querySelector('.orb-gift svg')).not.toBeNull();
    expect((container.querySelector('.orb-gift') as HTMLElement).style.getPropertyValue('--from-x')).toBe(`${400 - window.innerWidth / 2}px`);
    expect(screen.getByRole('status').textContent).toBe('Donné à Ifa');
    // What Ifa did, said later by the brain: plain text.
    await send('orb-chip', { text: '‮Rangé dans Factures' });
    expect(screen.getByRole('status').querySelector('bdi')?.textContent).toBe('Rangé dans Factures');
    await send('drop-zone', { phase: 'weird' });
    expect(input.drop).toBe('accepted');
  });
});
