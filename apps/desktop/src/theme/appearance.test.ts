// @vitest-environment jsdom
import { describe, expect, it, vi } from 'vitest';

const handlers = new Map<string, (e: { payload: unknown }) => void>();
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(() => Promise.reject(new Error('no core'))) }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (name: string, cb: (e: { payload: unknown }) => void) => {
    handlers.set(name, cb);
    return () => handlers.delete(name);
  }),
}));

const { APPEARANCE_EVENT, followAppearance, onAppearance } = await import('./theme');

describe('live appearance', () => {
  it('appearance_event_applies_theme_and_accent', async () => {
    const root = { dataset: {} as DOMStringMap };
    const off = followAppearance(root);
    await vi.waitFor(() => expect(handlers.has(APPEARANCE_EVENT)).toBe(true));
    handlers.get(APPEARANCE_EVENT)!({ payload: { key: 'ui.theme', value: 'dark' } });
    handlers.get(APPEARANCE_EVENT)!({ payload: { key: 'ui.accent', value: 'brass' } });
    expect(root.dataset).toEqual({ theme: 'dark', accent: 'brass' });
    // Unknown values fall back to the defaults; junk payloads are ignored.
    handlers.get(APPEARANCE_EVENT)!({ payload: { key: 'ui.accent', value: '<img>' } });
    handlers.get(APPEARANCE_EVENT)!({ payload: null });
    expect(root.dataset).toEqual({ theme: 'dark' });
    off();
    await vi.waitFor(() => expect(handlers.has(APPEARANCE_EVENT)).toBe(false));
  });

  it('orb look keys reach their listener', async () => {
    const seen: [string, unknown][] = [];
    const off = onAppearance((k, v) => seen.push([k, v]));
    await vi.waitFor(() => expect(handlers.has(APPEARANCE_EVENT)).toBe(true));
    handlers.get(APPEARANCE_EVENT)!({ payload: { key: 'orb.eyes', value: 'pills' } });
    expect(seen).toEqual([['orb.eyes', 'pills']]);
    off();
  });
});
