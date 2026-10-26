// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';

// The orb draws with WebGL, which jsdom lacks.
vi.mock('../orb/Orb', () => ({
  Orb: ({ label }: { label: string }) => <div role="img" aria-label={label} />,
  createOrbInput: () => ({ cursor: null, gaze: null, level: 0, levelAt: -Infinity, happyAt: -Infinity, wake: () => undefined }),
}));
vi.stubGlobal(
  'ResizeObserver',
  class {
    observe() {}
    disconnect() {}
  },
);
// No 2D canvas in jsdom (it would only log that): the graph and the zone sample draw nothing.
HTMLCanvasElement.prototype.getContext = (() => null) as typeof HTMLCanvasElement.prototype.getContext;
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const { Gallery } = await import('./Gallery');
const { invoke } = await import('@tauri-apps/api/core');

afterEach(cleanup);

describe('dev gallery', () => {
  it('opens every page on the fake core', async () => {
    render(<Gallery />);
    // Its own fake core answers, never the real one.
    await expect(invoke('memory_stats')).resolves.toMatchObject({ episodes: 1 });
    const pages = screen.getByRole('combobox', { name: 'Page' });
    const ids = [...pages.querySelectorAll('option')].map((o) => o.value);
    expect(ids.length).toBeGreaterThan(12);
    for (const id of ids) {
      fireEvent.change(pages, { target: { value: id } });
      await act(async () => new Promise((r) => setTimeout(r, id === "alerts" ? 250 : 20)));
      const host = document.querySelector('.gallery-frame') ?? document.querySelector('.gallery-page')!;
      expect(host.querySelectorAll('input, button, [role]').length, id).toBeGreaterThan(0);
    }
    fireEvent.click(screen.getByRole('switch', { name: 'Réduire les animations' }));
    expect(document.documentElement.dataset.reduceMotion).toBe('');
    fireEvent.click(screen.getByRole('radio', { name: 'Sombre' }));
    expect(document.documentElement.dataset.theme).toBe('dark');
  });
});
