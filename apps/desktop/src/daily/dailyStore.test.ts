import { describe, expect, it } from 'vitest';
import type { Alert, Automation, DailyEvent, RecapEntry, Reminder } from '@ifa/protocol';
import {
  unavailableFix,
  dndActive,
  dndChoiceOf,
  dndChoices,
  INITIAL_DAILY,
  automationActArgs,
  automationCondition,
  automationRow,
  automationWhen,
  muteChoices,
  noticeIdOf,
  parseDailyEvent,
  panelReminders,
  reduceDaily,
  snoozeChoices,
  visibleAlerts,
  type DailyUiState,
} from './dailyStore';

const alert = (id: string, extra: Partial<Alert> = {}): Alert => ({
  id,
  type: 'reminder',
  title: `Rappel ${id}`,
  body: null,
  at: 1_000,
  late: false,
  reminderId: id.replace('reminder:', ''),
  recapId: null,
  actions: ['done', 'snooze', 'dismiss'],
  ...extra,
});

const run = (events: DailyEvent[], from: DailyUiState = INITIAL_DAILY) => events.reduce(reduceDaily, from);

describe('reduceDaily', () => {
  it('stack of 4 alerts shows the 3 newest, newest first', () => {
    const s = run(['a', 'b', 'c', 'd'].map((id) => ({ kind: 'alert', alert: alert(`reminder:${id}`) })));
    expect(visibleAlerts(s).map((a) => a.id)).toEqual(['reminder:d', 'reminder:c', 'reminder:b']);
  });

  it('closing a visible card brings the hidden one back', () => {
    const s = run([
      ...['a', 'b', 'c', 'd'].map((id): DailyEvent => ({ kind: 'alert', alert: alert(`reminder:${id}`) })),
      { kind: 'alert_closed', id: 'reminder:d', reason: 'done' },
    ]);
    expect(visibleAlerts(s).map((a) => a.id)).toEqual(['reminder:c', 'reminder:b', 'reminder:a']);
  });

  it('a later alert of the same reminder replaces its card (superseded)', () => {
    const s = run([
      { kind: 'alert', alert: alert('reminder:a', { type: 'prealert' }) },
      { kind: 'alert', alert: alert('reminder:b') },
      { kind: 'alert', alert: alert('reminder:a', { type: 'followup' }) },
    ]);
    expect(s.alerts.map((a) => [a.id, a.type])).toEqual([
      ['reminder:a', 'followup'],
      ['reminder:b', 'reminder'],
    ]);
  });

  it('alert_closed removes the card', () => {
    const s = run([
      { kind: 'alert', alert: alert('reminder:a') },
      { kind: 'alert_closed', id: 'reminder:a', reason: 'superseded' },
    ]);
    expect(s.alerts).toEqual([]);
  });

  it('panel_changed and recap_ready mark the snapshot stale; dnd updates the header', () => {
    expect(run([{ kind: 'panel_changed' }]).stale).toBe(true);
    expect(run([{ kind: 'recap_ready', recapId: 'r1' }]).stale).toBe(true);
    const dnd = { until: 5_000, auto: null };
    expect(run([{ kind: 'dnd', dnd }]).dnd).toEqual(dnd);
  });

  it('keeps a bounded stack', () => {
    const s = run(Array.from({ length: 40 }, (_, i): DailyEvent => ({ kind: 'alert', alert: alert(`notice:${i}`) })));
    expect(s.alerts.length).toBeLessThanOrEqual(20);
    expect(s.alerts[0]!.id).toBe('notice:39');
  });
});

describe('parseDailyEvent', () => {
  it('accepts a valid event and refuses anything else', () => {
    expect(parseDailyEvent({ kind: 'panel_changed' })).toEqual({ kind: 'panel_changed' });
    expect(parseDailyEvent({ kind: 'alert', alert: { id: 'x' } })).toBeNull();
    expect(parseDailyEvent('nope')).toBeNull();
  });
});

describe('snooze_choices_compute_epochs', () => {
  const at = (d: Date) => d.getTime();
  it('before 18:00, « ce soir » is today 18:00', () => {
    const now = new Date(2026, 9, 21, 14, 30);
    const c = snoozeChoices(now);
    expect(c.map((x) => x.key)).toEqual(['10m', '1h', 'evening', 'tomorrow']);
    expect(c[0]!.at).toBe(at(now) + 10 * 60_000);
    expect(c[1]!.at).toBe(at(now) + 60 * 60_000);
    expect(c[2]!.at).toBe(at(new Date(2026, 9, 21, 18, 0)));
    expect(c[3]!.at).toBe(at(new Date(2026, 9, 22, 9, 0)));
  });

  it('after 18:00, « ce soir » becomes tomorrow 18:00', () => {
    const c = snoozeChoices(new Date(2026, 9, 21, 19, 5));
    expect(c[2]!.at).toBe(at(new Date(2026, 9, 22, 18, 0)));
    expect(c[2]!.key).toBe('evening');
  });

  it('at the end of the month, tomorrow rolls over', () => {
    const c = snoozeChoices(new Date(2026, 9, 31, 23, 0));
    expect(c[3]!.at).toBe(at(new Date(2026, 10, 1, 9, 0)));
  });

  it('every choice is a whole number of minutes from now', () => {
    const now = new Date(2026, 9, 21, 14, 30, 42);
    for (const c of snoozeChoices(now)) {
      expect(Number.isInteger(c.minutes)).toBe(true);
      expect(c.minutes).toBeGreaterThanOrEqual(1);
      expect(now.getTime() + c.minutes * 60_000).toBeGreaterThanOrEqual(c.at);
    }
  });
});

const reminder = (id: string, dueAt: number, state: Reminder['state'] = 'scheduled'): Reminder => ({
  id,
  title: id,
  dueAt,
  localTime: '2026-10-21T10:00',
  recurrence: null,
  prealertMin: 5,
  channel: 'bubble',
  state,
  late: false,
  repeats: 0,
  createdBy: 'user',
  taskId: null,
});

describe('panel_lists_ringing_first', () => {
  it('ringing reminders come first, then by due time', () => {
    const list = panelReminders([
      reminder('later', 3_000),
      reminder('ring-late', 2_000, 'ringing'),
      reminder('soon', 1_000),
      reminder('ring-early', 500, 'ringing'),
    ]);
    expect(list.map((r) => r.id)).toEqual(['ring-early', 'ring-late', 'soon', 'later']);
  });
});

describe('muteChoices', () => {
  const entry = (category: RecapEntry['category'], extra: Partial<RecapEntry> = {}): RecapEntry => ({
    id: 'e1',
    sourceId: 'gmail',
    category,
    title: 't',
    from: 'Paul',
    at: 0,
    detail: null,
    ...extra,
  });

  it('never_offers_a_category_mute_for_important_categories', () => {
    for (const c of ['client', 'quote', 'invoice', 'proposal', 'awaiting_reply', 'urgent', 'event', 'other'] as const) {
      expect(muteChoices(entry(c)), c).toEqual(['sender', 'source']);
    }
    expect(muteChoices(entry('newsletter'))).toEqual(['sender', 'category', 'source']);
    expect(muteChoices(entry('prospecting', { from: null }))).toEqual(['category', 'source']);
  });

  it('offers_nothing_for_ifa_items', () => {
    expect(muteChoices(entry('reminder', { sourceId: 'ifa', from: null }))).toEqual([]);
    expect(muteChoices(entry('task', { sourceId: 'ifa' }))).toEqual([]);
  });
});

describe('automations', () => {
  const auto = (extra: Partial<Automation> = {}): Automation => ({
    id: 'a1',
    title: 'Résumé des mails',
    instruction: 'tous les jours à 18 h, lis mes mails et fais-moi un résumé',
    schedule: { times: ['18:00'], date: null, repeat: { freq: 'daily', interval: 1 } },
    on: null,
    state: 'active',
    nextRunAt: null,
    lastRun: null,
    sends: null,
    ...extra,
  });

  it('panel_lists_automations_with_state', () => {
    expect(automationRow(auto())).toMatchObject({ when: 'tous les jours à 18:00', state: 'Active', last: null, sends: null, actions: ['pause', 'run_now', 'delete'] });
    const paused = automationRow(
      auto({ state: 'paused', lastRun: { at: new Date(2026, 9, 21, 18, 2).getTime(), status: 'waiting_owner' }, sends: { app: 'WhatsApp', recipient: 'Maman' } }),
    );
    expect(paused).toMatchObject({ state: 'En pause', last: 'Dernier passage\u202f: attend votre accord à 18:02', sends: 'Envoie à Maman sur WhatsApp', actions: ['resume', 'run_now', 'delete'] });
    const sent = (v?: boolean) => automationRow(auto({ lastRun: { at: 0, status: 'done', ...(v === undefined ? {} : { sent: v }) }, sends: { app: 'WhatsApp', recipient: 'Maman' } })).sends;
    expect(sent(true)).toBe('Envoie à Maman sur WhatsApp · Envoyé');
    expect(sent(false)).toBe('Envoie à Maman sur WhatsApp · En attente de votre accord');
    expect(sent()).toBe('Envoie à Maman sur WhatsApp');
    // Restored after a delete: its grant is gone.
    expect(automationRow(auto({ sends: { app: 'WhatsApp', recipient: 'Maman', revoked: true } })).sends).toBe('En attente de votre accord');
  });

  it('schedule_in_words', () => {
    expect(automationWhen({ times: ['08:00', '12:00', '18:00'], date: null, repeat: { freq: 'daily', interval: 1 } })).toBe('tous les jours à 08:00, 12:00 et 18:00');
    expect(automationWhen({ times: ['09:00'], date: null, repeat: { freq: 'weekly', interval: 1, byWeekday: ['mo', 'th'] } })).toBe('chaque lundi et jeudi à 09:00');
    expect(automationWhen({ times: ['09:00'], date: null, repeat: { freq: 'weekly', interval: 2, byWeekday: ['tu'] } })).toBe('toutes les 2 semaines, le mardi à 09:00');
    expect(automationWhen({ times: ['07:30'], date: '2026-10-22', repeat: null })).toBe('le 22/10/2026 à 07:30');
    expect(automationWhen({ times: ['09:00'], date: '2026-11-05', repeat: { freq: 'monthly', interval: 1 } })).toBe('chaque mois, le 5 à 09:00');
  });

  it('event_condition_in_words', () => {
    expect(automationCondition({ kind: 'notice', source: 'gmail', from: 'comptable', importantOnly: false })).toBe('quand un mail de « comptable » arrive');
    expect(automationCondition({ kind: 'notice', source: 'whatsapp', from: null, importantOnly: true })).toBe('quand un message WhatsApp important arrive');
    expect(automationCondition({ kind: 'notice', source: 'slack', from: null, importantOnly: true })).toBe('quand une notification slack importante arrive');
    expect(automationCondition({ kind: 'app_opened', bundleId: 'com.figma.Desktop', name: 'Figma' })).toBe('quand vous ouvrez Figma');
    expect(automationCondition({ kind: 'power', state: 'wake' })).toBe('au réveil du Mac');
    expect(automationCondition({ kind: 'file_added', folder: '/Users/me/Factures/', pattern: null })).toBe('quand un fichier arrive dans Factures');
    expect(automationCondition({ kind: 'file_added', folder: '/Users/me/Factures', pattern: '*.pdf' })).toBe('quand un fichier « *.pdf » arrive dans Factures');
    expect(automationCondition({ kind: 'calendar_soon', minutesBefore: 10, titleMatch: null })).toBe('10 min avant chaque rendez-vous');
    expect(automationRow(auto({ schedule: null, on: { kind: 'power', state: 'unlock' } })).when).toBe('au déverrouillage du Mac');
  });

  it('automation_act_buttons_call_command', () => {
    for (const action of ['pause', 'resume', 'delete', 'run_now'] as const) {
      expect(automationActArgs('a1', action)).toEqual(['automation_act', { id: 'a1', action }]);
    }
  });
});

describe('noticeIdOf', () => {
  it('notice_card_mute_targets_its_notice', () => {
    expect(noticeIdOf(alert('notice:abc123', { type: 'notice' }))).toBe('abc123');
    expect(noticeIdOf(alert('reminder:r1'))).toBeNull();
    expect(noticeIdOf(alert('notice:bad id', { type: 'notice' }))).toBeNull();
  });
});

describe('do-not-disturb choices', () => {
  const at = (h: number, m = 0) => new Date(2026, 9, 22, h, m);
  it('ends one hour later, this evening at 18:00 (midnight once past), tomorrow at 9:00', () => {
    const c = Object.fromEntries(dndChoices(at(10)).map((x) => [x.key, x.until]));
    expect(c).toEqual({ off: null, hour: at(11).getTime(), evening: at(18).getTime(), tomorrow: new Date(2026, 9, 23, 9).getTime() });
    expect(dndChoices(at(19)).find((x) => x.key === 'evening')!.until).toBe(new Date(2026, 9, 23, 0).getTime());
  });

  it('names the active choice from its end', () => {
    const now = at(10);
    for (const { key, until } of dndChoices(now)) expect(dndChoiceOf(until, now)).toBe(key);
    // Set elsewhere (a quarter past two): a manual pause, shown as the hour pill.
    expect(dndChoiceOf(at(14, 15).getTime(), now)).toBe('hour');
    expect(dndChoiceOf(at(9).getTime(), now)).toBe('off');
    expect(dndChoiceOf(undefined, now)).toBe('off');
    // After midnight: « demain », chosen yesterday, ends at 9:00 today.
    expect(dndChoiceOf(at(9).getTime(), at(0, 30))).toBe('tomorrow');
  });

  it('is active while manual and unexpired, or during a quiet moment', () => {
    const now = at(10).getTime();
    expect(dndActive(null, now)).toBe(false);
    expect(dndActive({ until: null, auto: null }, now)).toBe(false);
    expect(dndActive({ until: now + 1, auto: null }, now)).toBe(true);
    expect(dndActive({ until: now, auto: null }, now)).toBe(false);
    expect(dndActive({ until: null, auto: 'camera' }, now)).toBe(true);
  });
});

describe('unavailable recap sources', () => {
  it('point to the setting that fixes them, or to nothing when Ifa retries by itself', () => {
    expect(unavailableFix('weather', 'no_home_city')).toBe('daily.you');
    expect(unavailableFix('calendar', 'permission')).toBe('daily.calendar');
    expect(unavailableFix('gmail', 'permission')).toBe('screen.permissions');
    expect(unavailableFix('gmail', 'needs_screen_control')).toBe('screen.permissions');
    expect(unavailableFix('whatsapp', 'screen_off')).toBe('screen.task_apps');
    expect(unavailableFix('whatsapp', 'refused')).toBe('privacy.sensitive_apps');
    for (const r of ['busy', 'offline', 'error', 'timeout', 'interrupted', 'not_signed_in', null]) expect(unavailableFix('gmail', r)).toBeNull();
  });
});
