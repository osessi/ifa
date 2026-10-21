import { join } from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AutomationSchedule } from '@ifa/protocol';
import { openDatabase, type Db } from '../src/db/open.js';
import { MAX_ACTIVE_REMINDERS, TooManyRemindersError, newReminder } from '../src/daily/reminders.js';
import { RETENTION_MS, getRun, heldNotices, insertNotice, insertReminder, insertRun, updateReminder } from '../src/daily/repo.js';
import { DailyService } from '../src/daily/service.js';
import { createRegistry, settingsFromDb, toolErrorOf } from '../src/tools/registry.js';
import type { CoreClient } from '../src/tools/types.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const TZ = 'Europe/Paris';
const NOW = Date.parse('2026-10-21T08:00:00Z');
const H = 3_600_000;
const DAY = 24 * H;
const core = { request: async () => ({}) } as unknown as CoreClient;
const DAILY: AutomationSchedule = { times: ['18:00'], date: null, repeat: { freq: 'daily', interval: 1 } };

const closers: (() => void)[] = [];
afterEach(() => {
  for (const c of closers.splice(0)) c();
  vi.useRealTimers();
});

function setup(now: () => number = () => NOW) {
  const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
  const settings = settingsFromDb(db);
  const service = new DailyService({ db, server: { notify: () => true, request: core.request } as never, settings, now, timeZone: () => TZ });
  closers.push(() => {
    service.close();
    db.close();
  });
  return { db, service, settings };
}

/** Bulk rows straight into the table (no scheduler pass per row). */
function fill(db: Db, n: number, prefix: string): void {
  db.raw.transaction(() => {
    for (let i = 0; i < n; i++) {
      insertReminder(db, newReminder({ id: `${prefix}${i}`, title: `${prefix}${i}`, at: NOW + H, prealertMin: 0, channel: 'both', createdBy: 'user' }, NOW, TZ));
    }
  })();
}

const create = (service: DailyService, title: string) => service.createReminder({ title, at: NOW + H, createdBy: 'user', speechUnsafe: false, turnId: null });

describe('reminder cap', () => {
  it('missed_rows_do_not_count_toward_cap', async () => {
    const { db, service, settings } = setup();
    fill(db, MAX_ACTIVE_REMINDERS, 'r');
    for (let i = 0; i < 10; i++) updateReminder(db, `r${i}`, { state: 'missed', nextFireAt: null });
    expect(service.activeReminderCount()).toBe(MAX_ACTIVE_REMINDERS - 10);
    for (let i = 0; i < 10; i++) create(service, `new${i}`);
    expect(() => create(service, 'one too many')).toThrow(TooManyRemindersError);
    // The agent tool counts the same way.
    const reg = createRegistry({ core, fetch, settings, now: () => new Date(NOW), timeZone: TZ, daily: service });
    updateReminder(db, 'r10', { state: 'missed', nextFireAt: null });
    const spec = reg.get('reminder_create')!;
    expect(await spec.run(spec.input.parse({ text: 'Encore', at: '2026-10-22T15:00' }), { turnId: 't', callId: 'c', signal: new AbortController().signal, taint: { tainted: false, localOnly: false }, conversationId: 'conv' })).toMatchObject({
      id: expect.any(String),
    });
    const refused = await spec.run(spec.input.parse({ text: 'Trop', at: '2026-10-22T15:00' }), { turnId: 't', callId: 'c', signal: new AbortController().signal, taint: { tainted: false, localOnly: false }, conversationId: 'conv' }).catch(toolErrorOf);
    expect(refused).toMatchObject({ error: 'too_many' });
  });

  it('restore_respects_cap_500', () => {
    const { db, service } = setup();
    const r = create(service, 'Appeler la banque');
    const cancelled = service.actOnReminder(r.id, { action: 'cancel' }, 'user')!;
    fill(db, MAX_ACTIVE_REMINDERS, 'f');
    expect(() => service.restoreReminder(r, cancelled.updatedAt, 'user')).toThrow(TooManyRemindersError);
    expect(service.activeReminderCount()).toBe(MAX_ACTIVE_REMINDERS);
    // Restoring a row that stays active (an undone snooze) needs no room.
    const snoozed = service.actOnReminder('f0', { action: 'snooze', minutes: 10 }, 'user')!;
    expect(service.restoreReminder({ ...snoozed, state: 'scheduled' }, snoozed.updatedAt, 'user')).toBe(true);
  });
});

describe('retention', () => {
  function seedOld(db: Db, service: DailyService, now: number, tag: string): string {
    const old = now - RETENTION_MS - H;
    insertNotice(db, { id: `n-${tag}`, source: 'mail', at: old, importance: 'normal', title: 't', body: null, sender: null, speechUnsafe: true, routed: 'held', recapId: null });
    const a = service.createAutomation({ title: `Résumé ${tag}`, instruction: 'lis mes mails', schedule: DAILY, turnId: null });
    insertRun(db, { id: `run-${tag}`, automationId: a.id, scheduledAt: old, status: 'done', endedAt: old });
    db.raw.prepare('UPDATE automations SET deleted_at = ? WHERE id = ?').run(old, a.id);
    return a.id;
  }
  const automationExists = (db: Db, id: string) => db.raw.prepare('SELECT 1 FROM automations WHERE id = ?').get(id) !== undefined;

  it('purge_runs_on_start_and_daily', () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
    vi.setSystemTime(NOW);
    const { db, service } = setup(() => Date.now());
    const first = seedOld(db, service, NOW, 'a');
    insertNotice(db, { id: 'n-recent', source: 'mail', at: NOW - DAY, importance: 'normal', title: 't', body: null, sender: null, speechUnsafe: true, routed: 'held', recapId: null });
    service.start();
    expect(heldNotices(db, 0).map((n) => n.id)).toEqual(['n-recent']);
    expect(getRun(db, 'run-a')).toBeNull();
    expect(automationExists(db, first)).toBe(false);
    const audit = db.raw.prepare("SELECT payload_json FROM audit_log WHERE action = 'daily.purged'").get() as { payload_json: string };
    expect(JSON.parse(audit.payload_json)).toMatchObject({ notices: 1, automationRuns: 1, automations: 1 });

    // A day later, the same timer purges again without a restart.
    const second = seedOld(db, service, NOW + DAY, 'b');
    vi.advanceTimersByTime(DAY + H);
    expect(getRun(db, 'run-b')).toBeNull();
    expect(automationExists(db, second)).toBe(false);
    expect(heldNotices(db, 0).map((n) => n.id)).toEqual(['n-recent']);
  });
});
