// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';

const sent: [string, unknown][] = [];
let fit = { shown: true, notch: null as null | { width: number; height: number }, notchLeft: null as number | null };
vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (cmd: string, args?: unknown) => {
    sent.push([cmd, args]);
    return cmd === 'band_fit' ? fit : null;
  }),
}));
const handlers = new Map<string, (e: { payload: unknown }) => void>();
const deliver = (payload: unknown, name = 'band-event') => handlers.get(name)?.({ payload });
vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({
    listen: vi.fn(async (name: string, cb: (e: { payload: unknown }) => void) => {
      handlers.set(name, cb);
      return () => undefined;
    }),
  }),
}));

const { Band, BandView, layoutNotch } = await import('./Band');
const { INITIAL_BAND, next } = await import('./fsm');

afterEach(() => {
  cleanup();
  sent.length = 0;
});

const fits = () => sent.filter(([c]) => c === 'band_fit').map(([, a]) => a);

describe('band window', () => {
  it('asks for its size per state and nothing once empty', async () => {
    fit = { shown: false, notch: null, notchLeft: null };
    render(<Band />);
    await act(async () => undefined);
    expect(fits()).toEqual([{ width: 0, height: 0 }]);
    fit = { shown: true, notch: null, notchLeft: null };
    await act(async () => deliver({ type: 'start', kind: 'dictation' }));
    expect(fits().at(-1)).toEqual({ width: 236, height: 34 });
    expect(screen.getByRole('status', { name: 'Dictée en cours' })).toBeTruthy();
    await act(async () => deliver({ type: 'end', kind: 'dictation' }));
    expect(fits().at(-1)).toEqual({ width: 0, height: 0 });
    expect(screen.queryByRole('status')).toBeNull();
    // A file dragged over the band: it says « let go ».
    await act(async () => deliver({ type: 'start', kind: 'drop' }));
    expect(screen.getByText('Donnez-le à Ifa')).toBeTruthy();
    await act(async () => deliver({ phase: 'hover' }, 'drop-zone'));
    expect(screen.getByText('Lâchez, Ifa le prend')).toBeTruthy();
    expect((document.querySelector('.band') as HTMLElement).dataset.hover).toBe('');
    await act(async () => deliver({ type: 'end', kind: 'drop' }));
    // Not an event of ours: ignored.
    await act(async () => deliver({ type: 'start', kind: 'window', data: {} }));
    expect(fits().at(-1)).toEqual({ width: 0, height: 0 });
  });

  it('a call card names its call to the core when it asks for room', async () => {
    fit = { shown: true, notch: null, notchLeft: null };
    render(<Band />);
    await act(async () => deliver({ type: 'start', kind: 'call', data: { caller: 'Awa', app: 'FaceTime', callId: 7 } }));
    expect(fits().at(-1)).toMatchObject({ callId: 7 });
    await act(async () => deliver({ type: 'end', kind: 'call' }));
    expect((fits().at(-1) as { callId?: number }).callId).toBeUndefined();
  });

  it('lays itself out around the notch the core reports', async () => {
    fit = { shown: false, notch: { width: 190, height: 32 }, notchLeft: null };
    render(<Band />);
    await act(async () => undefined);
    fit = { shown: true, notch: { width: 190, height: 32 }, notchLeft: 100 };
    await act(async () => deliver({ type: 'start', kind: 'meeting' }));
    expect(fits().at(-1)).toEqual({ width: 190 + 184 + 16, height: 32 });
    const band = document.querySelector('.band') as HTMLElement;
    expect(band.dataset.notch).toBe('');
    expect(band.style.getPropertyValue('--notch-left')).toBe('100px');
    // Moved beside the orb (no wrap): flat again.
    expect(layoutNotch({ shown: true, notch: { width: 190, height: 32 }, notchLeft: null })).toBeNull();
  });

  it('card buttons go to the core, the caller as plain text', async () => {
    const m = next(INITIAL_BAND, { type: 'start', kind: 'call', data: { caller: '‮<img src=x>Awa', app: 'FaceTime', callId: 4 } }, 0);
    const { container } = render(<BandView state="call" model={m} now={0} notch={null} />);
    expect(container.querySelector('img')).toBeNull();
    expect(screen.getByText('<img src=x>Awa').tagName).toBe('BDI');
    expect(screen.getByRole('alert', { name: 'Appel entrant' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Décrocher' }));
    fireEvent.click(screen.getByRole('button', { name: 'Refuser' }));
    expect(sent).toEqual([
      ['band_action', { kind: 'call', action: 'answer', id: 4 }],
      ['band_action', { kind: 'call', action: 'decline', id: 4 }],
    ]);
  });

  it('words each notice from its key', () => {
    const show = (data: object) => {
      const m = next(INITIAL_BAND, { type: 'start', kind: 'notice', data }, 0);
      const r = render(<BandView state="notice" model={m} now={0} notch={null} />);
      const text = r.container.textContent;
      r.unmount();
      return text;
    };
    expect(show({ notice: 'filesReceived', count: 1 })).toBe('Ifa a reçu le fichier');
    expect(show({ notice: 'filesReceived', count: 3 })).toBe('Ifa a reçu 3 fichiers');
    expect(show({ notice: 'folderRefused' })).toContain('dossier');
  });

  it('a mic-only meeting says so on its card; its stop button goes to the core', () => {
    const m = next(INITIAL_BAND, { type: 'start', kind: 'meeting', data: { app: 'zoom.us', micOnly: true } }, 0);
    render(<BandView state="meeting" model={m} now={65_000} notch={null} />);
    expect(screen.getByRole('img', { name: /Seul votre micro/ })).toBeTruthy();
    expect(screen.getByText('1:05')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Arrêter l’enregistrement' }));
    expect(sent).toEqual([['band_action', { kind: 'meeting', action: 'stop' }]]);
  });
  it('a dictation shows its phases, never its text, and offers « Copier » when not pasted', async () => {
    fit = { shown: true, notch: null, notchLeft: null };
    render(<Band />);
    await act(async () => deliver({ type: 'start', kind: 'dictation', data: { phase: 'transcribing' } }));
    expect(screen.getByText('Transcription…')).toBeTruthy();
    expect(fits().at(-1)).toEqual({ width: 236, height: 34 });
    await act(async () => deliver({ type: 'start', kind: 'dictation', data: { phase: 'copied', reason: 'secure', text: 'secret' }, ttlMs: 15000 }));
    expect(screen.getByRole('status', { name: 'Champ protégé : rien n’a été collé' })).toBeTruthy();
    expect(screen.queryByText('secret')).toBeNull();
    // Laid out as a notice.
    expect(fits().at(-1)).toEqual({ width: 336, height: 40 });
    fireEvent.click(screen.getByRole('button', { name: 'Copier' }));
    expect(sent.at(-1)).toEqual(['band_action', { kind: 'dictation', action: 'copy' }]);
    await act(async () => deliver({ type: 'start', kind: 'dictation', data: { phase: 'error', reason: 'mic' }, ttlMs: 4000 }));
    expect(screen.getByText('Micro indisponible pour la dictée')).toBeTruthy();
    await act(async () => deliver({ type: 'start', kind: 'dictation', data: { phase: 'error', reason: 'micPermission' }, ttlMs: 4000 }));
    expect(screen.getByText('Autorisez le micro dans Réglages › Autorisations')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Copier' })).toBeNull();
  });
});
