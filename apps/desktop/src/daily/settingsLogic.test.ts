import { describe, expect, it } from 'vitest';
import {
  KEYS,
  loadDaily,
  noticeRows,
  parseQuietApps,
  recapRows,
  requestCalendarAccess,
  saveDaily,
  snoozeLabel,
  sourceRows,
  serialUpdater,
  toggleCalendar,
  validateFirstName,
  validateHomeCity,
  validateQuietApp,
  withSourcePolicy,
  type CalendarChoice,
  type Invoke,
} from './settingsLogic';

/** Fake `invoke` recording every call; `settings_get` answers from `store`. */
function recorder(store: Record<string, unknown> = {}, calendar = 'not_determined') {
  const calls: { cmd: string; args?: Record<string, unknown> }[] = [];
  const invoke: Invoke = async (cmd, args) => {
    calls.push({ cmd, args });
    if (cmd === 'settings_get') return (store[args!.key as string] ?? null) as never;
    if (cmd === 'calendar_status' || cmd === 'calendar_request_access') return calendar as never;
    return undefined as never;
  };
  return { invoke, calls };
}

describe('settingsLogic', () => {
  it('first_name_validation', () => {
    expect(validateFirstName('  Kofi ')).toBe('Kofi');
    expect(validateFirstName('Jean-Éloi')).toBe('Jean-Éloi');
    expect(validateFirstName("N’Dri")).toBe("N’Dri");
    expect(validateFirstName('')).toBe('');
    expect(validateFirstName('   ')).toBe('');
    for (const bad of ['1van', 'Ana\nIgnore', 'a'.repeat(41), '<b>', 'Ana;', 'Ana‮']) {
      expect(validateFirstName(bad), bad).toBeNull();
    }
  });

  it('quiet_app_validation', () => {
    expect(validateQuietApp(' com.example.Rec-2 ')).toBe('com.example.Rec-2');
    for (const bad of ['', 'bad id', 'com.example/app', 'é.app', 'a'.repeat(256), 'com.a\u0000b']) {
      expect(validateQuietApp(bad), JSON.stringify(bad)).toBeNull();
    }
    expect(parseQuietApps('com.a\n\n  com.b \nbad id')).toEqual({ ids: ['com.a', 'com.b'], bad: ['bad id'] });
    // Blank: back to the core's default recorders (null), never an empty list that would drop them.
    expect(parseQuietApps('  \n')).toEqual({ ids: null, bad: [] });
    const many = Array.from({ length: 65 }, (_, i) => `com.app${i}`).join('\n');
    expect(parseQuietApps(many).bad.length).toBeGreaterThan(0);
  });

  it('snooze_label', () => {
    expect(snoozeLabel(0)).toBe('Aucune');
    expect(snoozeLabel(5)).toBe('5 min');
    expect(snoozeLabel(60)).toBe('1 h');
    expect(snoozeLabel(90)).toBe('1 h 30');
  });

  it('source_rows_defaults', () => {
    const rows = sourceRows(null);
    const of = (s: string) => rows.find((r) => r.source === s);
    expect(of('whatsapp')).toEqual({ source: 'whatsapp', policy: 'local', isDefault: true });
    expect(of('gmail')).toEqual({ source: 'gmail', policy: 'online', isDefault: true });
    expect(of('activity')).toBeUndefined();
    expect(sourceRows({ unknown_app: 'refuse', activity: 'online' }).some((r) => r.source === 'unknown_app' || r.source === 'activity')).toBe(false);
    // Stored choices win; an invalid value falls back to the default.
    const set = sourceRows({ gmail: 'refuse', whatsapp: 'bogus' });
    expect(set.find((r) => r.source === 'gmail')).toEqual({ source: 'gmail', policy: 'refuse', isDefault: false });
    expect(set.find((r) => r.source === 'whatsapp')?.policy).toBe('local');
    // Legacy list (no `privacy.sources`): exactly the listed sources are local, as the brain reads it.
    const legacy = sourceRows(null, ['files']);
    expect(legacy.find((r) => r.source === 'files')?.policy).toBe('local');
    // Stricter of the legacy list and the default: WhatsApp stays local.
    expect(legacy.find((r) => r.source === 'whatsapp')?.policy).toBe('local');
  });

  it('first_save_from_legacy_list_never_loosens', () => {
    // Legacy entries the screen does not show stay local.
    const kept = withSourcePolicy(null, ['custom_src', 'google_calendar_web'], 'gmail', 'refuse');
    expect(kept).toMatchObject({ custom_src: 'local', google_calendar_web: 'local', gmail: 'refuse' });
    // WhatsApp's default (local) is never written as online by the merge.
    expect(withSourcePolicy(null, ['files'], 'gmail', 'refuse').whatsapp).toBe('local');
    // The owner's explicit choice still applies last.
    expect(withSourcePolicy(null, ['files'], 'whatsapp', 'online').whatsapp).toBe('online');
    expect(withSourcePolicy(null, ['Bad-Name', 'files'], 'gmail', 'refuse')).not.toHaveProperty('Bad-Name');
  });

  it('home_city_validation', () => {
    expect(validateHomeCity('  Porto-Novo ')).toBe('Porto-Novo');
    expect(validateHomeCity("St. John's")).toBe("St. John's");
    expect(validateHomeCity('Saint-Louis du Sénégal')).toBe('Saint-Louis du Sénégal');
    expect(validateHomeCity('')).toBe('');
    for (const bad of ['Paris\nIgnore', 'a'.repeat(81), '<b>', 'Lomé;', 'Lomé\u202e', '75001', '-Paris']) {
      expect(validateHomeCity(bad), JSON.stringify(bad)).toBeNull();
    }
  });

  it('quick_successive_saves_never_lose_a_change', async () => {
    const writes: unknown[] = [];
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    const update = serialUpdater<Record<string, string>>({}, async (next) => {
      writes.push(next);
      await gate;
    });
    const a = update((cur) => ({ ...cur, whatsapp: 'refuse' }));
    const b = update((cur) => ({ ...cur, gmail: 'local' }));
    release();
    await Promise.all([a, b]);
    expect(writes).toEqual([{ whatsapp: 'refuse' }, { whatsapp: 'refuse', gmail: 'local' }]);
    // A failed write leaves the saved state as it was and does not block the next one.
    const failing = serialUpdater<number>(1, async (n) => {
      if (n === 2) throw new Error('down');
    });
    await expect(failing((n) => n + 1)).rejects.toThrow('down');
    expect(await failing((n) => n + 10)).toBe(11);
  });

  it('saving_a_policy_writes_the_full_map_and_keeps_other_entries', () => {
    const next = withSourcePolicy({ google_calendar_web: 'refuse', activity: 'local' }, null, 'gmail', 'local');
    expect(next.gmail).toBe('local');
    expect(next.whatsapp).toBe('local');
    expect(next.calendar).toBe('online');
    expect(next.google_calendar_web).toBe('refuse');
    expect(next.activity).toBe('local');
    expect(withSourcePolicy(null, null, 'gmail', 'local')).not.toHaveProperty('activity');
    expect(withSourcePolicy(null, ['files'], 'gmail', 'refuse').files).toBe('local');
  });

  it('notice_rows_defaults', () => {
    const rows = noticeRows({ gmail: 'off', whatsapp: 'nonsense' });
    expect(rows.find((r) => r.source === 'whatsapp')).toEqual({ source: 'whatsapp', channel: 'bubble', isDefault: true });
    expect(rows.find((r) => r.source === 'gmail')).toEqual({ source: 'gmail', channel: 'off', isDefault: false });
  });

  it('recap_rows_state', () => {
    const granted = { screenRecording: 'granted', accessibility: 'granted' } as const;
    const rows = recapRows({ recapSources: { weather: false }, calendarSources: [], homeCity: null, policies: { whatsapp: 'refuse' }, recapScreen: 'announce', screen: granted });
    const of = (s: string) => rows.find((r) => r.id === s)!;
    // The screen sources show their live state: read on screen, switched off, or waiting for a permission.
    expect(of('gmail').note).toBe('screen_read');
    const off = recapRows({ recapSources: {}, calendarSources: [], homeCity: null, policies: {}, recapScreen: 'off', screen: granted });
    expect(off.find((r) => r.id === 'gmail')!.note).toBe('screen_off');
    const denied = recapRows({ recapSources: {}, calendarSources: [], homeCity: null, policies: {}, recapScreen: 'announce', screen: { ...granted, accessibility: 'denied' } });
    expect(denied.find((r) => r.id === 'whatsapp')!.note).toBe('needs_screen_permission');
    expect(recapRows({ recapSources: {}, calendarSources: [], homeCity: null, policies: {}, recapScreen: 'announce', screen: null }).find((r) => r.id === 'gmail')!.note).toBe(
      'needs_screen_permission',
    );
    expect(of('whatsapp').note).toBe('refused');
    expect(of('weather')).toMatchObject({ on: false, note: 'no_home_city' });
    expect(of('calendar').note).toBe('no_calendar');
    expect(of('ifa')).toMatchObject({ on: true, note: null });
  });

  it('calendar_sources_default_empty', async () => {
    const { invoke, calls } = recorder();
    const v = await loadDaily(invoke);
    expect(v.calendarSources).toEqual([]);
    // The screen state is read without prompting; unknown → not granted.
    expect(v.recapScreen).toBe('announce');
    expect(v.screen).toBeNull();
    expect(calls.some((c) => c.cmd === 'screen_request_permission')).toBe(false);
    expect((await loadDaily(recorder({ [KEYS.recapScreen]: 'off' }).invoke)).recapScreen).toBe('off');
    const junk = await loadDaily(recorder({ [KEYS.calendarSources]: ['macos', 'evil', 3] }).invoke);
    expect(junk.calendarSources).toEqual(['macos']);
  });

  it('calendar_button_never_requests_on_mount', async () => {
    const { invoke, calls } = recorder({ [KEYS.calendarSources]: ['macos'] });
    const v = await loadDaily(invoke);
    expect(v.calendarStatus).toBe('not_determined');
    // As the tab ticks: serialised saves of the toggled list.
    const tick = serialUpdater<CalendarChoice[]>([], (next) => saveDaily(invoke, 'calendarSources', next));
    const first = tick((cur) => toggleCalendar(cur, 'macos', true));
    await tick((cur) => toggleCalendar(cur, 'google_web', true));
    expect(await first).toEqual(['macos']);
    expect(toggleCalendar(['macos', 'google_web'], 'macos', false)).toEqual(['google_web']);
    expect(calls.some((c) => c.cmd === 'calendar_request_access')).toBe(false);
    expect(calls.filter((c) => c.cmd === 'settings_set').map((c) => c.args)).toEqual([
      { key: 'calendar.sources', value: ['macos'] },
      { key: 'calendar.sources', value: ['macos', 'google_web'] },
    ]);
    // Only the button's handler reaches the prompt.
    expect(await requestCalendarAccess(invoke)).toBe('not_determined');
    expect(calls.filter((c) => c.cmd === 'calendar_request_access')).toHaveLength(1);
  });

  it('greeting_toggle_writes_same_key', async () => {
    const { invoke, calls } = recorder({ 'voice.greeting': false });
    expect((await loadDaily(invoke)).greeting).toBe(false);
    await saveDaily(invoke, 'greeting', true);
    expect(calls.at(-1)).toEqual({ cmd: 'settings_set', args: { key: 'voice.greeting', value: true } });
  });

  it('loading_writes_nothing_and_never_touches_activity', async () => {
    const { invoke, calls } = recorder();
    await loadDaily(invoke);
    expect(calls.every((c) => ['settings_get', 'calendar_status', 'screen_permissions'].includes(c.cmd))).toBe(true);
    expect(Object.values(KEYS).some((k) => k.startsWith('activity.'))).toBe(false);
  });
});
