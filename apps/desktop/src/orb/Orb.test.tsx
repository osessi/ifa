// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, render, screen } from '@testing-library/react';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(() => Promise.reject(new Error('no core'))) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(() => Promise.resolve(() => undefined)) }));

import { Orb } from './Orb';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe('Orb', () => {
  it('fallback_when_no_webgl', () => {
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
    render(<Orb state="listening" label="Ifa écoute" />);
    expect(screen.getByRole('img', { name: 'Ifa écoute' })).toBeTruthy();
    expect(screen.getByTestId('orb-fallback')).toBeTruthy();
  });

  it('orb_follows_accent_live', async () => {
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
    render(<Orb state="sleeping" label="Ifa est au repos" />);
    // Let the start-up reads (accessibility preferences) settle first.
    await act(() => new Promise((r) => setTimeout(r, 0)));
    const stop = () => screen.getByTestId('orb-fallback').querySelector('stop')!.getAttribute('stop-color');
    const before = stop();
    // The settings change the root's accent (core `appearance` event): no restart needed.
    await act(async () => {
      document.documentElement.dataset.accent = 'laterite';
      await new Promise((r) => setTimeout(r, 0));
    });
    expect(stop()).not.toBe(before);
    delete document.documentElement.dataset.accent;
  });
});
