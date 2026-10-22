import { describe, expect, it, vi } from 'vitest';
import type { EventCondition } from '@ifa/protocol';
import { EVENT_TURN_FR } from '../src/agent/prompts.fr.js';
import { CONDITION_FR } from '../src/daily/phrases.fr.js';
import type { Notice } from '../src/daily/notices.js';
import { CalendarSoon, eventTurn, matchEvent, nameMatches, type SystemEvent } from '../src/triggers/events.js';
import type { AutomationRow } from '../src/daily/repo.js';
import type { CoreClient } from '../src/tools/types.js';

// Expectations below use the macOS app ids and words (picked when the modules load).
vi.hoisted(() => {
  process.env.IFA_TEST_OS ??= 'macos';
});

const notice = (over: Partial<Notice> = {}): SystemEvent => ({
  kind: 'notice',
  notice: { id: 'n1', source: 'gmail', at: 1, importance: 'normal', title: 'Facture', body: null, sender: 'Élodie — Comptable', speechUnsafe: true, ...over },
});
const onNotice = (over: Partial<Extract<EventCondition, { kind: 'notice' }>> = {}): EventCondition => ({ kind: 'notice', source: 'gmail', from: null, importantOnly: false, ...over });

describe('matchEvent', () => {
  it('notice_matches_source_sender_importance', () => {
    expect(matchEvent(onNotice(), notice())).toBe(true);
    expect(matchEvent(onNotice({ source: 'whatsapp' }), notice())).toBe(false);
    // Sender: case- and accent-insensitive substring.
    expect(matchEvent(onNotice({ from: 'comptable' }), notice())).toBe(true);
    expect(matchEvent(onNotice({ from: 'elodie' }), notice())).toBe(true);
    expect(matchEvent(onNotice({ from: 'banque' }), notice())).toBe(false);
    expect(matchEvent(onNotice({ from: 'comptable' }), notice({ sender: null }))).toBe(false);
    expect(matchEvent(onNotice({ importantOnly: true }), notice())).toBe(false);
    expect(matchEvent(onNotice({ importantOnly: true }), notice({ importance: 'important' }))).toBe(true);
    expect(matchEvent(onNotice(), { kind: 'power', state: 'wake', at: 1 })).toBe(false);
  });

  it('ifa_notices_never_match', () => {
    expect(matchEvent(onNotice({ source: 'ifa' }), notice({ source: 'ifa' }))).toBe(false);
  });

  it('own_app_open_does_not_match', () => {
    const cond: EventCondition = { kind: 'app_opened', bundleId: 'com.figma.Desktop', name: 'Figma' };
    expect(matchEvent(cond, { kind: 'app_opened', bundleId: 'com.figma.desktop', at: 1, ownAction: false })).toBe(true);
    expect(matchEvent(cond, { kind: 'app_opened', bundleId: 'com.figma.Desktop', at: 1, ownAction: true })).toBe(false);
    expect(matchEvent(cond, { kind: 'app_opened', bundleId: 'com.apple.Safari', at: 1, ownAction: false })).toBe(false);
  });

  it('power_state_matches', () => {
    expect(matchEvent({ kind: 'power', state: 'wake' }, { kind: 'power', state: 'wake', at: 1 })).toBe(true);
    expect(matchEvent({ kind: 'power', state: 'wake' }, { kind: 'power', state: 'unlock', at: 1 })).toBe(false);
  });

  it('file_added_matches_folder_and_glob', () => {
    const cond: EventCondition = { kind: 'file_added', folder: '/Users/me/Factures', pattern: '*.pdf' };
    const file = (folder: string, name: string): SystemEvent => ({ kind: 'file_added', folder, name, at: 1, ownAction: false });
    expect(matchEvent(cond, file('/Users/me/Factures', 'mars.PDF'))).toBe(true);
    expect(matchEvent(cond, file('/users/me/factures/', 'mars.pdf'))).toBe(true);
    expect(matchEvent(cond, file('/Users/me/Factures', 'mars.docx'))).toBe(false);
    expect(matchEvent(cond, file('/Users/me/Autres', 'mars.pdf'))).toBe(false);
    expect(matchEvent({ ...cond, pattern: null }, file('/Users/me/Factures', 'n’importe quoi'))).toBe(true);
    expect(nameMatches('facture-??.pdf', 'Facture-03.pdf')).toBe(true);
    expect(nameMatches('facture-??.pdf', 'Facture-3.pdf')).toBe(false);
    expect(nameMatches('*rapport*', 'Le Rapport final.docx')).toBe(true);
    expect(nameMatches('é*', 'Etat.txt')).toBe(true);
  });

  it('own_file_move_does_not_match', () => {
    const cond: EventCondition = { kind: 'file_added', folder: '/Users/me/Factures', pattern: null };
    expect(matchEvent(cond, { kind: 'file_added', folder: '/Users/me/Factures', name: 'a.pdf', at: 1, ownAction: true })).toBe(false);
  });

  it('calendar_title_match', () => {
    const ev = (title: string): SystemEvent => ({ kind: 'calendar_soon', eventKey: 'k', title, location: null, startAt: 1, origin: 'calendar' });
    expect(matchEvent({ kind: 'calendar_soon', minutesBefore: 10, titleMatch: null }, ev('Dentiste'))).toBe(true);
    expect(matchEvent({ kind: 'calendar_soon', minutesBefore: 10, titleMatch: 'reunion d’equipe' }, ev('Réunion d’équipe — lundi'))).toBe(true);
    expect(matchEvent({ kind: 'calendar_soon', minutesBefore: 10, titleMatch: 'dentiste' }, ev('Réunion'))).toBe(false);
  });
});

describe('eventTurn', () => {
  it('wraps_external_content_under_its_source', () => {
    const t = eventTurn('Mails comptable', 'quand je reçois un mail de la comptable, résume-le-moi', notice());
    expect(t.source).toBe('gmail');
    expect(t.text.startsWith(EVENT_TURN_FR('Mails comptable', 'quand je reçois un mail de la comptable, résume-le-moi'))).toBe(true);
    expect(t.text).toContain('Comptable');
    const file = eventTurn('Factures', 'renomme', { kind: 'file_added', folder: '/Users/me/Factures', name: 'x.pdf', at: 1, ownAction: false });
    expect(file.source).toBe('filename');
    expect(eventTurn('Réveil', 'dis-moi mes rendez-vous', { kind: 'power', state: 'wake', at: 1 }).source).toBeNull();
  });

  it('calendar_event_keeps_its_origin', () => {
    const ev = (origin: 'calendar' | 'google_calendar_web'): SystemEvent => ({ kind: 'calendar_soon', eventKey: 'k', title: 'Dentiste', location: null, startAt: 1, origin });
    expect(eventTurn('Lieu', 'rappelle-moi le lieu', ev('calendar')).source).toBe('calendar');
    expect(eventTurn('Lieu', 'rappelle-moi le lieu', ev('google_calendar_web')).source).toBe('google_calendar_web');
  });

  it('condition_in_words', () => {
    expect(CONDITION_FR({ kind: 'notice', source: 'gmail', from: 'comptable', importantOnly: false })).toBe('quand un mail de « comptable » arrive');
    expect(CONDITION_FR({ kind: 'notice', source: 'whatsapp', from: null, importantOnly: true })).toBe('quand un message WhatsApp important arrive');
    expect(CONDITION_FR({ kind: 'app_opened', bundleId: 'com.figma.Desktop', name: 'Figma' })).toBe('quand vous ouvrez Figma');
    expect(CONDITION_FR({ kind: 'power', state: 'wake' })).toBe('au réveil du Mac');
    expect(CONDITION_FR({ kind: 'file_added', folder: '/Users/me/Factures', pattern: null })).toBe('quand un fichier arrive dans Factures');
    expect(CONDITION_FR({ kind: 'calendar_soon', minutesBefore: 10, titleMatch: null })).toBe('10 min avant chaque rendez-vous');
  });
});

describe('CalendarSoon', () => {
  const MIN = 60_000;
  const row = (on: EventCondition, id = 'a1') => ({ id, state: 'active', on }) as unknown as AutomationRow;

  function soon(o: { sources: string[]; policy?: Record<string, 'online' | 'local' | 'refuse'>; now: () => number }) {
    const calls: string[] = [];
    const core = {
      request: async (m: string) => {
        calls.push(m);
        throw new Error(`unexpected ${m}`);
      },
    } as unknown as CoreClient;
    const cal = new CalendarSoon({
      core,
      settings: { get: (k) => (k === 'calendar.sources' ? o.sources : null) },
      policy: (s) => o.policy?.[s] ?? 'online',
      now: o.now,
      listActive: () => [row({ kind: 'calendar_soon', minutesBefore: 10, titleMatch: null })],
    });
    return { cal, calls };
  }
  const web = (at: number) => [{ sourceId: 'google_calendar_web', externalId: 'e1', at, kind: 'event' as const, from: null, subject: 'Point client', text: 'Point client', trusted: false }];

  it('google_web_events_come_from_the_recap_read_only', async () => {
    let now = 0;
    const { cal, calls } = soon({ sources: ['google_web'], now: () => now });
    await cal.refresh(true);
    // No native read and no screen read of its own.
    expect(calls).toEqual([]);
    expect(cal.nextAt()).toBeNull();
    cal.ingestWeb(web(60 * MIN));
    expect(cal.nextAt()).toBe(50 * MIN);
    now = 50 * MIN;
    const due = cal.due(now);
    expect(due).toHaveLength(1);
    expect(due[0]!.event).toMatchObject({ kind: 'calendar_soon', origin: 'google_calendar_web', title: 'Point client' });
    expect(cal.due(now + MIN)).toEqual([]);
  });

  it('refused_web_policy_hides_its_events', () => {
    const { cal } = soon({ sources: ['google_web'], policy: { google_calendar_web: 'refuse' }, now: () => 0 });
    cal.ingestWeb(web(60 * MIN));
    expect(cal.nextAt()).toBeNull();
    expect(cal.allowed()).toBe(false);
  });

  it('missed_while_asleep_runs_only_before_start', () => {
    const { cal } = soon({ sources: ['google_web'], now: () => 0 });
    cal.ingestWeb(web(60 * MIN));
    // Woken at 10:05 for a 10:00 event: nothing (but it is spent).
    expect(cal.due(65 * MIN)).toEqual([]);
    expect(cal.nextAt()).toBeNull();
    // Woken at 9:55 for the same kind of event: it still fires.
    const other = soon({ sources: ['google_web'], now: () => 0 }).cal;
    other.ingestWeb(web(60 * MIN));
    expect(other.due(55 * MIN)).toHaveLength(1);
  });
});
