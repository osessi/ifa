import { describe, expect, it } from 'vitest';
import type { Automation, HotkeyBinding, TapBinding } from '@ifa/protocol';
import {
  bonjourPreset,
  calendarCondition,
  defaultTapBindings,
  eventRequest,
  folderMessage,
  heardLabel,
  hotkeyStatusLabel,
  initialTriggers,
  loadTriggers,
  parseHeard,
  pickFolder,
  reduceTriggers,
  sideChoices,
  tapRow,
  validateBinding,
  type Invoke,
  type TriggersEvent,
} from './triggersStore';

function recorder(answers: Record<string, unknown> = {}) {
  const calls: string[] = [];
  const invoke: Invoke = async (cmd, args) => {
    calls.push(cmd);
    if (cmd === 'settings_get') return (answers[String(args?.key)] ?? null) as never;
    return (answers[cmd] ?? null) as never;
  };
  return { invoke, calls };
}

const tap = (id: string, count: number, side: string, action: unknown = { kind: 'builtin', id: 'listen' }) =>
  ({ id, pattern: { count, side }, action }) as TapBinding;
const reduce = (evs: TriggersEvent[]) => evs.reduce(reduceTriggers, initialTriggers);

describe('triggersStore', () => {
  it('binding_validation_mirrors_protocol', () => {
    const none: TapBinding[] = [];
    expect(validateBinding('tap', tap('t-1', 2, 'any'), none)).toBe('ok');
    expect(validateBinding('tap', tap('t-1', 5, 'any'), none)).toBe('invalid');
    expect(validateBinding('tap', tap('t-1', 1, 'any'), none)).toBe('invalid');
    expect(validateBinding('tap', tap('t-1', 2, 'up'), none)).toBe('invalid');
    expect(validateBinding('tap', tap('Bad Id', 2, 'any'), none)).toBe('invalid');
    expect(validateBinding('tap', tap('t-1', 2, 'any', { kind: 'instruction', text: '' }), none)).toBe('invalid');
    expect(validateBinding('tap', tap('t-1', 2, 'any', { kind: 'instruction', text: 'x'.repeat(501) }), none)).toBe('invalid');
    expect(validateBinding('tap', tap('t-1', 2, 'any', { kind: 'instruction', text: 'mets ma playlist focus' }), none)).toBe('ok');
    // One action per (count, side); eight taps and twelve hotkeys at most.
    expect(validateBinding('tap', tap('t-2', 2, 'any'), [tap('t-1', 2, 'any')])).toBe('duplicate');
    expect(validateBinding('tap', tap('t-2', 2, 'left'), [tap('t-1', 2, 'any')])).toBe('ok');
    const eight = Array.from({ length: 8 }, (_, i) => tap(`t-${i}`, 2 + (i % 3), ['any', 'left', 'right'][i % 3]!));
    expect(validateBinding('tap', tap('t-9', 4, 'left'), eight)).toBe('full');
    const hk = (id: string, accelerator: string): HotkeyBinding => ({ id, accelerator, action: { kind: 'builtin', id: 'listen' } });
    const twelve = Array.from({ length: 12 }, (_, i) => hk(`k-${i}`, `CommandOrControl+${i}`));
    expect(validateBinding('hotkey', hk('k-x', 'Alt+K'), twelve)).toBe('full');
    expect(validateBinding('hotkey', hk('k-x', 'Alt+1'), [hk('k-1', 'Alt+1')])).toBe('duplicate');
    expect(validateBinding('hotkey', hk('k-x', ''), [])).toBe('invalid');
  });

  it('claps_shown_apart_from_knocks', () => {
    // The test mode tells a clap from a tap.
    expect(heardLabel(parseHeard({ kind: 'clap', count: 2, side: null, confidence: 1 })!)).toBe('Claquement : deux fois');
    expect(heardLabel(parseHeard({ count: 2, side: null, confidence: 1 })!)).toBe('Tapotement : 2 coups');
    // « Bonjour »: a valid clap binding with an editable instruction, not a duplicate of two knocks.
    const hello = bonjourPreset();
    expect(validateBinding('tap', hello, [tap('any-2', 2, 'any')])).toBe('ok');
    expect(validateBinding('tap', { ...hello, id: 'other' }, [hello])).toBe('duplicate');
    expect(tapRow(hello, false)).toEqual({ label: 'Double claquement de mains', inactive: false });
    expect(hello.action).toEqual({ kind: 'instruction', text: expect.stringContaining('bonjour') });
    expect(validateBinding('tap', { ...hello, pattern: { ...hello.pattern, count: 3 } }, [])).toBe('invalid');
  });

  it('side_controls_hidden_without_side', () => {
    expect(sideChoices(false)).toEqual(['any']);
    expect(sideChoices(true)).toEqual(['any', 'left', 'right']);
  });

  it('default_tap_bindings_shown_per_side_availability', () => {
    const loaded = (sideAvailable: boolean, taps: unknown = null): TriggersEvent => ({ kind: 'loaded', enabled: true, sensitivity: 0.7, taps, hotkeys: [], sideAvailable });
    expect(reduce([loaded(false)]).taps.map((b) => `${b.pattern.count}:${b.pattern.side}`)).toEqual(['2:any', '3:any']);
    const sided = reduce([loaded(true)]);
    expect(sided.taps.map((b) => [b.pattern.count, b.pattern.side, b.action])).toEqual([
      [2, 'right', { kind: 'builtin', id: 'listen' }],
      [3, 'right', { kind: 'builtin', id: 'stop' }],
      [2, 'left', { kind: 'builtin', id: 'panel_open' }],
      [3, 'left', { kind: 'builtin', id: 'dnd_toggle' }],
    ]);
    expect(sided).toMatchObject({ enabled: true, sensitivity: 0.7, sideAvailable: true });
    // Stored bindings win, invalid entries dropped.
    expect(reduce([loaded(false, [tap('a-1', 4, 'any'), { id: 'x' }])]).taps.map((b) => b.id)).toEqual(['a-1']);
  });

  it('inactive_sided_binding_offers_fallback', () => {
    const left = tap('left-2', 2, 'left');
    expect(tapRow(left, false)).toEqual({ label: '2 coups à gauche', inactive: true });
    expect(tapRow(left, true).inactive).toBe(false);
    expect(tapRow(tap('any-3', 3, 'any'), false)).toEqual({ label: '3 coups n’importe où', inactive: false });
    // « Utiliser les réglages sans côté »: every fallback binding works without a side.
    expect(defaultTapBindings(false).every((b) => !tapRow(b, false).inactive)).toBe(true);
  });

  it('calibration_events_update_view', () => {
    const heard = { kind: 'knock' as const, count: 2, side: 'right' as const, confidence: 0.9 };
    // Not testing: a stray event changes nothing.
    expect(reduce([{ kind: 'tap_detected', heard }]).heard).toEqual([]);
    const s = reduce([
      { kind: 'testing', on: true },
      { kind: 'tap_detected', heard },
      { kind: 'tap_detected', heard: { kind: 'knock', count: 3, side: null, confidence: 0.6 } },
    ]);
    expect(s.heard.map(heardLabel)).toEqual(['Tapotement : 3 coups', 'Tapotement : 2 coups — droite']);
    const waiting = reduceTriggers(s, { kind: 'side_waiting' });
    expect(waiting).toMatchObject({ side: 'waiting', testing: true, heard: [] });
    const ok = reduceTriggers(waiting, { kind: 'side_calibrated', ok: true });
    expect(ok).toMatchObject({ side: 'ok', sideAvailable: true });
    expect(reduceTriggers(waiting, { kind: 'side_calibrated', ok: false })).toMatchObject({ side: 'failed', sideAvailable: false });
    expect(reduceTriggers(s, { kind: 'side_unavailable' }).side).toBe('unavailable');
    expect(reduceTriggers(waiting, { kind: 'testing', on: false })).toMatchObject({ testing: false, side: 'idle' });
  });

  it('hotkey_taken_status_shown', () => {
    const s = reduce([{ kind: 'statuses', statuses: [{ id: 'k-1', ok: false, error: 'taken' }, { id: 'k-2', ok: true, error: null }] }]);
    expect(hotkeyStatusLabel(s.statuses['k-1'])).toBe('déjà utilisé par une autre application');
    expect(hotkeyStatusLabel(s.statuses['k-2'])).toBe('actif');
    expect(hotkeyStatusLabel(undefined)).toBeNull();
  });

  it('folder_pick_only_on_click', async () => {
    const { invoke, calls } = recorder({ taps_hardware: { sideAvailable: false }, hotkeys_status: [], automations_list: { items: [] }, folder_pick: { ok: true, path: '/Users/x/Factures' } });
    const evs = await loadTriggers(invoke);
    reduce([...evs, { kind: 'testing', on: true }, { kind: 'tap_detected', heard: { kind: 'knock', count: 2, side: null, confidence: 1 } }]);
    expect(calls).not.toContain('folder_pick');
    const picked = await pickFolder(invoke);
    expect(calls.filter((c) => c === 'folder_pick')).toHaveLength(1);
    expect(reduce([picked]).folder).toEqual({ ok: true, path: '/Users/x/Factures' });
    // A cancelled pick keeps what was shown.
    const s = reduceTriggers(reduce([picked]), { kind: 'folder', result: { ok: false, reason: 'cancelled' } });
    expect(s.folder).toEqual({ ok: true, path: '/Users/x/Factures' });
  });

  it('access_denied_explanation_shown', () => {
    expect(folderMessage({ ok: false, reason: 'access_denied' })).toEqual({
      text: 'Accès refusé : à autoriser dans Réglages Système › Confidentialité › Fichiers et dossiers.',
      error: true,
    });
    expect(folderMessage({ ok: false, reason: 'external_volume' }).text).toBe('Emplacement non pris en charge.');
    expect(folderMessage({ ok: false, reason: 'other_apps_data' }).text).toBe('Emplacement non pris en charge.');
    expect(folderMessage({ ok: false, reason: 'weird' }).text).toBe('Ce dossier ne peut pas être surveillé.');
    expect(folderMessage({ ok: true, path: '/Users/x/F' })).toEqual({ text: 'Dossier choisi : /Users/x/F', error: false });
  });

  it('calendar_condition_disabled_without_source', () => {
    expect(calendarCondition(null, null)).toEqual({ ok: false, reason: 'noSource' });
    expect(calendarCondition(['nope'], {})).toEqual({ ok: false, reason: 'noSource' });
    expect(calendarCondition(['macos'], { calendar: 'refuse' })).toEqual({ ok: false, reason: 'refused' });
    expect(calendarCondition(['google_web'], { calendar: 'local' })).toEqual({ ok: true });
    // As the brain: the web calendar alone also needs its own policy.
    expect(calendarCondition(['google_web'], { google_calendar_web: 'refuse' })).toEqual({ ok: false, reason: 'refused' });
    expect(calendarCondition(['google_web', 'macos'], { google_calendar_web: 'refuse' })).toEqual({ ok: true });
  });

  it('event_requests_are_the_owners_words_within_bounds', () => {
    expect(eventRequest({ kind: 'file', path: '/Users/x/Factures', pattern: '*.pdf', instruction: 'range-le' })).toBe(
      'Quand un fichier « *.pdf » arrive dans le dossier « /Users/x/Factures », range-le',
    );
    expect(eventRequest({ kind: 'file', path: 'relative', pattern: '', instruction: 'range-le' })).toBeNull();
    expect(eventRequest({ kind: 'file', path: '/a', pattern: 'a/b', instruction: 'x' })).toBeNull();
    expect(eventRequest({ kind: 'calendar', minutes: 10, title: '', instruction: 'rappelle-moi le lieu' })).toBe(
      '10 minutes avant chaque rendez-vous, rappelle-moi le lieu',
    );
    expect(eventRequest({ kind: 'calendar', minutes: 0, title: '', instruction: 'x' })).toBeNull();
    expect(eventRequest({ kind: 'calendar', minutes: 241, title: '', instruction: 'x' })).toBeNull();
    expect(eventRequest({ kind: 'calendar', minutes: 10, title: '', instruction: '  ' })).toBeNull();
  });

  it('only_event_automations_listed', () => {
    const base = { title: 't', instruction: 'i', state: 'active', nextRunAt: null, lastRun: null, sends: null } as const;
    const items = [
      { ...base, id: 'a', schedule: { kind: 'daily', times: ['09:00'] }, on: null },
      { ...base, id: 'b', schedule: null, on: { kind: 'power', state: 'wake' } },
    ] as unknown as Automation[];
    expect(reduce([{ kind: 'automations', items }]).events.map((a) => a.id)).toEqual(['b']);
  });
});
