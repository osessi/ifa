import { describe, expect, it } from 'vitest';
import { INITIAL_BAND, NOTICE_MS, PREVIEW_MAX, next, nextDeadline, parseBandEvent, visible, type BandEvent, type BandModel } from './fsm';
import { bandSize, elapsed, initials, levelBars, BAR_MAX, BAR_MIN, SHOULDER, WING } from './layout';

const run = (events: [BandEvent, number][], from: BandModel = INITIAL_BAND) => events.reduce((m, [ev, at]) => next(m, ev, at), from);

describe('band state machine', () => {
  it('fsm_priority_call_over_dictation', () => {
    const m = run([
      [{ type: 'start', kind: 'notice', data: { notice: 'filesReceived' } }, 0],
      [{ type: 'start', kind: 'meeting' }, 10],
      [{ type: 'start', kind: 'dictation' }, 20],
    ]);
    expect(visible(m, 30)).toBe('dictation');
    const ringing = next(m, { type: 'start', kind: 'call', data: { caller: 'Awa', app: 'FaceTime' } }, 40);
    expect(visible(ringing, 50)).toBe('call');
    // The call ends: back to what was live underneath, its timer still running from its start.
    const after = next(ringing, { type: 'end', kind: 'call' }, 60);
    expect(visible(after, 70)).toBe('dictation');
    expect(after.items.meeting?.since).toBe(10);
    expect(visible(run([[{ type: 'end', kind: 'dictation' }, 80]], after), 90)).toBe('meeting');
  });

  it('notice_auto_closes_after_4s', () => {
    const m = next(INITIAL_BAND, { type: 'start', kind: 'notice', data: { notice: 'tooMany' } }, 1000);
    expect(visible(m, 1000 + NOTICE_MS - 1)).toBe('notice');
    expect(nextDeadline(m)).toBe(1000 + NOTICE_MS);
    expect(visible(m, 1000 + NOTICE_MS)).toBe('hidden');
    const ticked = next(m, { type: 'tick' }, 1000 + NOTICE_MS);
    expect(ticked.items).toEqual({});
    expect(nextDeadline(ticked)).toBeNull();
    // Live activities never fold on their own; a drop may carry its own grace delay.
    const live = run([
      [{ type: 'start', kind: 'dictation' }, 0],
      [{ type: 'start', kind: 'drop', ttlMs: 5000 }, 0],
    ]);
    expect(visible(live, 4999)).toBe('drop');
    expect(visible(live, 60_000)).toBe('dictation');
  });

  it('hidden_when_fullscreen_video_unless_call', () => {
    const film = (ev: BandEvent) => next(INITIAL_BAND, ev, 0);
    for (const kind of ['notice', 'update', 'proposal'] as const)
      expect(visible(film({ type: 'start', kind, fullscreen: true }), 1), kind).toBe('hidden');
    expect(visible(film({ type: 'start', kind: 'call', data: { caller: 'Koffi' }, fullscreen: true }), 1)).toBe('call');
    // What the owner is doing right now still shows over a full-screen window.
    for (const kind of ['dictation', 'meeting', 'drop'] as const) expect(visible(film({ type: 'start', kind, fullscreen: true }), 1)).toBe(kind);
    // Without a full-screen window the same notice shows.
    expect(visible(film({ type: 'start', kind: 'notice' }), 1)).toBe('notice');
  });

  it('level follows the voice and rests when the dictation ends', () => {
    const m = run([
      [{ type: 'start', kind: 'dictation' }, 0],
      [{ type: 'level', level: 0.6 }, 10],
    ]);
    expect(m.level).toBe(0.6);
    expect(next(m, { type: 'end', kind: 'dictation' }, 20).level).toBe(0);
  });

  it('parses only well-formed events, bounded', () => {
    expect(parseBandEvent(null)).toBeNull();
    expect(parseBandEvent({ type: 'start', kind: 'panel' })).toBeNull();
    expect(parseBandEvent({ type: 'stop', kind: 'call' })).toBeNull();
    expect(parseBandEvent({ type: 'level', level: 7 })).toEqual({ type: 'level', level: 1 });
    expect(parseBandEvent({ type: 'level', level: 'loud' })).toBeNull();
    const long = 'A'.repeat(5000);
    const ev = parseBandEvent({ type: 'start', kind: 'call', data: { caller: long, app: 3, html: '<b>' }, ttlMs: 1e9, fullscreen: 'yes' });
    expect(ev).toEqual({ type: 'start', kind: 'call', data: { caller: 'A'.repeat(120) } });
    expect(parseBandEvent({ type: 'start', kind: 'notice', data: { notice: 'evil', count: -1 } })).toEqual({ type: 'start', kind: 'notice', data: {} });
    expect(parseBandEvent({ type: 'start', kind: 'notice', data: { notice: 'tooMany' }, ttlMs: 2000, fullscreen: true })).toEqual({
      type: 'start',
      kind: 'notice',
      data: { notice: 'tooMany' },
      ttlMs: 2000,
      fullscreen: true,
    });
  });
});

describe('band layout', () => {
  it('sizes each state, wrapping a notch', () => {
    expect(bandSize('hidden', null)).toEqual({ width: 0, height: 0 });
    expect(bandSize('dictation', null)).toEqual({ width: 220 + 2 * SHOULDER, height: 34 });
    const notch = { width: 190, height: 32 };
    // One row beside the camera housing, a card below it.
    expect(bandSize('dictation', notch)).toEqual({ width: 190 + 2 * WING + 2 * SHOULDER, height: 32 });
    expect(bandSize('call', notch)).toEqual({ width: 190 + 2 * WING + 2 * SHOULDER, height: 32 + 64 });
    expect(bandSize('notice', { width: 100, height: 38 }).height).toBe(38 + 40);
  });

  it('seed bars rest as dots and rise with the voice, middle tallest', () => {
    expect(levelBars(0)).toEqual(Array(7).fill(BAR_MIN));
    const loud = levelBars(1);
    expect(loud[3]).toBe(BAR_MAX);
    expect(loud).toEqual([...loud].reverse());
    expect(Math.max(...levelBars(Number.NaN))).toBe(BAR_MIN);
  });

  it('call id kept only as a positive safe integer', () => {
    const id = (callId: unknown) => (parseBandEvent({ type: 'start', kind: 'call', data: { callId } }) as { data: { callId?: number } }).data.callId;
    expect(id(4)).toBe(4);
    for (const bad of [0, -1, 1.5, '4', 2 ** 60, null]) expect(id(bad)).toBeUndefined();
  });

  it('caller initials are letters only', () => {
    expect(initials('Awa Mensah')).toBe('AM');
    expect(initials('koffi')).toBe('K');
    expect(initials('Élodie de la Tour')).toBe('ÉD');
    expect(initials('+229 01 23 45 67')).toBe('');
    expect(initials('\u202e<img> Awa')).toBe('IA');
  });

  it('only small PNG icons from the core are kept', () => {
    const png = 'data:image/png;base64,iVBORw0KGgo=';
    expect(parseBandEvent({ type: 'start', kind: 'call', data: { icon: png } })).toEqual({ type: 'start', kind: 'call', data: { icon: png } });
    for (const icon of ['https://x/y.png', 'data:image/svg+xml;base64,PHN2Zz4=', 'data:image/png;base64,<script>', `data:image/png;base64,${'A'.repeat(200_001)}`])
      expect(parseBandEvent({ type: 'start', kind: 'call', data: { icon } })).toEqual({ type: 'start', kind: 'call', data: {} });
  });

  it('timer reads m:ss then h:mm:ss', () => {
    expect(elapsed(0, 0)).toBe('0:00');
    expect(elapsed(0, 65_400)).toBe('1:05');
    expect(elapsed(0, 3_725_000)).toBe('1:02:05');
    expect(elapsed(10, 0)).toBe('0:00');
  });
  it('keeps only known dictation phases and reasons', () => {
    const data = (raw: unknown) => {
      const ev = parseBandEvent({ type: 'start', kind: 'dictation', data: raw });
      return ev?.type === 'start' ? ev.data : undefined;
    };
    expect(data({ phase: 'copied', reason: 'secure' })).toEqual({ phase: 'copied', reason: 'secure' });
    expect(data({ phase: 'pasting', reason: '<b>' })).toEqual({});
    expect(data({ phase: 'error', reason: 'mic', text: 'dictated words' })).toEqual({ phase: 'error', reason: 'mic' });
  });

  it('live dictation text is kept plain and bounded to its end', () => {
    const ev = parseBandEvent({ type: 'start', kind: 'dictation', data: { phase: 'listening', preview: `${'a'.repeat(300)}fin` } });
    const preview = ev?.type === 'start' ? ev.data?.preview : undefined;
    expect(preview).toHaveLength(PREVIEW_MAX);
    expect(preview?.endsWith('fin')).toBe(true);
    const none = parseBandEvent({ type: 'start', kind: 'dictation', data: { preview: 42 } });
    expect(none?.type === 'start' && none.data?.preview).toBeUndefined();
  });
});
