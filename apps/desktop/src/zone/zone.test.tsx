// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import fr from '../i18n/fr.json';

// Fake core: records commands and their arguments; answers from `answers`. No network, no OS.
const calls: [string, unknown][] = [];
let answers: Record<string, unknown> = {};
vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (cmd: string, args?: unknown) => {
    calls.push([cmd, args]);
    const a = answers[cmd];
    if (a instanceof Error) throw a;
    return a ?? null;
  }),
}));
let start: (() => void) | null = null;
vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({
    listen: async (name: string, cb: () => void) => {
      if (name === 'zone-start') start = cb;
      return () => undefined;
    },
  }),
}));

// jsdom has no canvas: a recording 2D context and a fixed PNG export.
const drawn: string[] = [];
const ctx = new Proxy({} as Record<string, unknown>, {
  get: (o, k: string) => (k in o ? o[k] : (...a: unknown[]) => void drawn.push(`${k}(${a.length})`)),
  set: (o, k: string, v) => ((o[k] = v), true),
});
HTMLCanvasElement.prototype.getContext = (() => ctx) as unknown as typeof HTMLCanvasElement.prototype.getContext;
HTMLCanvasElement.prototype.toDataURL = () => 'data:image/png;base64,QU5OT1RBVEVE';

const { ZoneOverlay } = await import('./ZoneOverlay');
const { ZoneEditor, ZoneEditorView, parseZoneState } = await import('./ZoneEditor');
const t = fr.zone.editor;
const norm = (s: string) => s.replace(/\s+/g, ' ');

beforeEach(() => {
  calls.length = 0;
  drawn.length = 0;
  answers = {};
  start = null;
});
afterEach(cleanup);

const ZONE = { image: 'data:image/png;base64,UE5H', width: 400, height: 200, scale: 2, app: 'Safari', localOnly: false, masked: true };

describe('zone overlay', () => {
  it('esc_closes_overlay_without_capture', () => {
    render(<ZoneOverlay />);
    const overlay = screen.getByRole('application', { name: fr.zone.overlay.label });
    fireEvent.pointerDown(overlay, { button: 0, clientX: 10, clientY: 10 });
    fireEvent.keyDown(window, { key: 'Escape' });
    // A late release after Esc sends nothing.
    fireEvent.pointerUp(overlay, { clientX: 200, clientY: 100 });
    expect(calls.map(([c]) => c)).toEqual(['zone_overlay_cancel']);
  });

  it('drag_sends_the_zone_and_the_view_size', () => {
    render(<ZoneOverlay />);
    expect(screen.getByRole('status').textContent).toBe(fr.zone.overlay.hint);
    const overlay = screen.getByRole('application');
    fireEvent.pointerDown(overlay, { button: 0, clientX: 300, clientY: 200 });
    fireEvent.pointerMove(overlay, { clientX: 100, clientY: 50 });
    // The size readout shows physical pixels.
    expect(screen.getByText(norm(`${200 * (window.devicePixelRatio || 1)} × ${150 * (window.devicePixelRatio || 1)}`))).toBeTruthy();
    fireEvent.pointerUp(overlay, { clientX: 100, clientY: 50 });
    expect(calls).toEqual([['zone_overlay_commit', { rect: { x: 100, y: 50, w: 200, h: 150 }, viewW: window.innerWidth, viewH: window.innerHeight }]]);
    // Once sent, nothing more until the next capture starts.
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(calls).toHaveLength(1);
  });

  it('a_new_capture_starts_fresh', async () => {
    render(<ZoneOverlay />);
    await act(async () => undefined);
    const overlay = screen.getByRole('application');
    fireEvent.pointerDown(overlay, { button: 0, clientX: 10, clientY: 10 });
    fireEvent.pointerUp(overlay, { clientX: 90, clientY: 90 });
    act(() => start?.());
    fireEvent.keyDown(window, { key: 'Escape' });
    expect(calls.map(([c]) => c)).toEqual(['zone_overlay_commit', 'zone_overlay_cancel']);
  });
});

describe('zone editor', () => {
  it('reads_its_zone_or_says_it_is_gone', async () => {
    expect(parseZoneState(ZONE)).toEqual(ZONE);
    expect(parseZoneState({ ...ZONE, image: 'javascript:1' })).toBeNull();
    expect(parseZoneState(null)).toBeNull();
    answers.zone_editor_state = null;
    render(<ZoneEditor />);
    expect(await screen.findByText(norm(t.gone))).toBeTruthy();
  });

  it('buttons_send_the_drawn_picture', async () => {
    const acts: [string, string | undefined][] = [];
    render(<ZoneEditorView zone={ZONE} onAct={async (a, png) => void acts.push([a, png])} onAsk={async () => null} />);
    // Draw an arrow, then paste it back into the app.
    const marks = document.querySelector('canvas.zone-marks')!;
    fireEvent.pointerDown(marks, { button: 0, clientX: 0, clientY: 0 });
    fireEvent.pointerMove(marks, { clientX: 0, clientY: 0 });
    fireEvent.pointerUp(marks);
    fireEvent.click(screen.getByRole('button', { name: norm(`${t.paste.replace('{app}', 'Safari')}`) }));
    fireEvent.click(screen.getByRole('button', { name: t.copy }));
    fireEvent.click(screen.getByRole('button', { name: t.save }));
    fireEvent.click(screen.getByRole('button', { name: t.close }));
    await act(async () => undefined);
    expect(acts).toEqual([
      ['paste', 'QU5OT1RBVEVE'],
      ['copy', 'QU5OT1RBVEVE'],
      ['save', 'QU5OT1RBVEVE'],
      ['close', undefined],
    ]);
    // The protected areas are said; the paste is the default button.
    expect(screen.getByText(norm(t.masked))).toBeTruthy();
    expect(document.activeElement?.textContent).toContain('Safari');
  });

  it('tools_and_undo', () => {
    render(<ZoneEditorView zone={ZONE} onAct={async () => undefined} onAsk={async () => null} />);
    const box = screen.getByRole('button', { name: t.tools.box });
    fireEvent.click(box);
    expect(box.getAttribute('aria-pressed')).toBe('true');
    fireEvent.click(screen.getByRole('button', { name: t.colors.blue }));
    expect(screen.getByRole('button', { name: t.colors.blue }).getAttribute('aria-pressed')).toBe('true');
    const undoBtn = screen.getByRole('button', { name: t.undo }) as HTMLButtonElement;
    expect(undoBtn.disabled).toBe(true);
  });

  it('ask_shows_the_answer_as_plain_text', async () => {
    const asked: string[] = [];
    render(
      <ZoneEditorView
        zone={ZONE}
        onAct={async () => undefined}
        onAsk={async (q) => {
          asked.push(q);
          return { answer: '<img src=x onerror=1> Le total est juste.' };
        }}
      />,
    );
    const send = screen.getByRole('button', { name: t.ask }) as HTMLButtonElement;
    expect(send.disabled).toBe(true);
    fireEvent.change(screen.getByLabelText(t.askLabel), { target: { value: '  Le total est-il juste ?  ' } });
    fireEvent.click(send);
    expect(await screen.findByText(/Le total est juste/)).toBeTruthy();
    expect(asked).toEqual(['Le total est-il juste ?']);
    expect(document.querySelector('.zone-answer img')).toBeNull();
  });

  it('ask_error_is_said', async () => {
    render(<ZoneEditorView zone={ZONE} onAct={async () => undefined} onAsk={async () => ({ error: 'screen_refused', message: 'Refusé ici.' })} />);
    fireEvent.change(screen.getByLabelText(t.askLabel), { target: { value: 'Quoi ?' } });
    fireEvent.click(screen.getByRole('button', { name: t.ask }));
    expect(await screen.findByText('Refusé ici.')).toBeTruthy();
  });
});
