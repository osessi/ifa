// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/react';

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
});
