import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import type { ActivitySession } from '@ifa/protocol';
import { describe, expect, it, vi } from 'vitest';
import { openDatabase, type Db } from '../src/db/open.js';
import { ACTIVITY_FLOOR_BUNDLES, recordSessions, screenTime } from '../src/memory/activity.js';
import { expireActivity } from '../src/memory/forget.js';
import { setSetting } from '../src/settings/store.js';
import { brainHarness, until } from './fakes/brainRpc.js';
import { KEY_A, useTempDir } from './helpers.js';

// Expectations below use the macOS app ids and words (picked when the modules load).
vi.hoisted(() => {
  process.env.IFA_TEST_OS ??= 'macos';
});

const tmp = useTempDir();
const { brain, ready } = brainHarness(tmp);
const S = 1000;
const MIN = 60 * S;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;
const NOW = Date.UTC(2026, 9, 21, 12);

const setup = (): Db => openDatabase(join(tmp(), 'ifa.db'), KEY_A);
const rows = (db: Db) => db.raw.prepare('SELECT app, bundle_id, title, started_at, ended_at FROM activity ORDER BY id').all() as any[];

function session(over: Partial<ActivitySession> = {}): ActivitySession {
  return { app: 'Safari', bundleId: 'com.apple.Safari', title: 'News', start: NOW - HOUR, end: NOW - HOUR + 10 * MIN, ...over };
}

describe('memory activity', () => {
  it('sessions_merged_and_clipped', () => {
    const db = setup();
    const a = NOW - HOUR;
    const sessions = [0, 1, 2].map((i) => session({ start: a + i * (10 * MIN + 3 * S), end: a + i * (10 * MIN + 3 * S) + 10 * MIN }));
    expect(recordSessions(db, sessions, NOW)).toBe(1);
    const r = rows(db);
    expect(r).toHaveLength(1);
    expect(r[0]).toMatchObject({ app: 'Safari', title: 'News', started_at: a, ended_at: sessions[2]!.end });
    // A later batch continuing the same window extends the stored row.
    expect(recordSessions(db, [session({ start: sessions[2]!.end + 2 * S, end: sessions[2]!.end + 2 * S + MIN })], NOW)).toBe(1);
    expect(rows(db)).toHaveLength(1);
    // Range starting in the middle of the first session: only the inside part counts.
    const t = screenTime(db, { from: a + 5 * MIN, to: a + 10 * MIN + 3 * S + 10 * MIN });
    expect(t).toEqual({ totalMinutes: 15, apps: [{ app: 'Safari', bundleId: 'com.apple.Safari', minutes: 15 }] });
  });

  it('different_title_or_gap_makes_new_row', () => {
    const db = setup();
    const a = NOW - HOUR;
    const written = recordSessions(
      db,
      [session({ start: a, end: a + MIN }), session({ title: 'Mail', start: a + MIN + S, end: a + 2 * MIN }), session({ title: 'Mail', start: a + 3 * MIN, end: a + 4 * MIN })],
      NOW,
    );
    expect(written).toBe(3);
  });

  it('merge_never_exceeds_max_session', () => {
    const db = setup();
    const a = NOW - 13 * HOUR;
    recordSessions(db, [session({ start: a, end: a + 12 * HOUR - MIN })], NOW);
    recordSessions(db, [session({ start: a + 12 * HOUR - MIN + S, end: a + 12 * HOUR + MIN })], NOW);
    expect(rows(db)).toHaveLength(2);
  });

  it('earlier_session_inserted_not_merged', () => {
    const db = setup();
    const a = NOW - HOUR;
    recordSessions(db, [session({ start: a, end: a + MIN })], NOW);
    recordSessions(db, [session({ start: a - 2 * MIN, end: a - MIN })], NOW);
    expect(rows(db)).toHaveLength(2);
  });

  it('denied_app_and_expired_sessions_dropped', () => {
    const db = setup();
    setSetting(db, 'legba.denied_apps', ['COM.example.Bank ']);
    setSetting(db, 'activity.retention_days', 30);
    const written = recordSessions(
      db,
      [session({ app: 'Bank', bundleId: 'com.example.bank' }), session({ start: NOW - 31 * DAY, end: NOW - 31 * DAY + MIN })],
      NOW,
    );
    expect(written).toBe(0);
    expect(rows(db)).toHaveLength(0);
  });

  it('floor_bundle_dropped_by_brain', () => {
    const db = setup();
    setSetting(db, 'legba.denied_apps', ['com.apple.Terminal']);
    const bundles = ['com.dashlane.Dashlane', 'com.1password.1password.helper', 'org.torproject.torbrowser', 'com.apple.Terminal.helper', 'com.apple.Notes'];
    recordSessions(
      db,
      bundles.map((bundleId, i) => session({ app: 'X', title: null, bundleId, start: NOW - HOUR + i * 2 * MIN, end: NOW - HOUR + i * 2 * MIN + MIN })),
      NOW,
    );
    expect(rows(db).map((r) => r.bundle_id)).toEqual(['com.apple.Notes']);
  });

  it('floor_matches_the_core', () => {
    const rust = readFileSync(new URL('../../../crates/ifa-screen/src/privacy.rs', import.meta.url), 'utf8');
    const list = (name: string) => {
      const body = new RegExp(`pub const ${name}: \\[&str; \\d+\\] =\\s*\\[([^\\]]*)\\]`).exec(rust)![1]!;
      return [...body.replace(/\/\/.*$/gm, '').matchAll(/"([^"]+)"/g)].map((m) => m[1]);
    };
    expect([...ACTIVITY_FLOOR_BUNDLES].sort()).toEqual([...list('ALWAYS_DENIED_BUNDLES'), ...list('ALWAYS_PRIVATE_BROWSER_BUNDLES')].sort());
  });

  it('text_cleaned', () => {
    const db = setup();
    recordSessions(db, [session({ app: 'Safa\u0000ri‮', title: '​\u0007 ' })], NOW);
    expect(rows(db)[0]).toMatchObject({ app: 'Safari', title: null });
  });

  it('bad_sessions_dropped', () => {
    const db = setup();
    const written = recordSessions(
      db,
      [
        session({ start: NOW - 10 * S, end: NOW - 7 * S }),
        session({ start: NOW, end: NOW + 2 * MIN }),
        session({ start: NOW - 14 * HOUR, end: NOW - HOUR }),
      ],
      NOW,
    );
    expect(written).toBe(0);
    expect(rows(db)).toHaveLength(0);
  });

  it('activity_disabled_records_nothing', () => {
    const db = setup();
    setSetting(db, 'activity.enabled', false);
    expect(recordSessions(db, [session()], NOW)).toBe(0);
    expect(rows(db)).toHaveLength(0);
  });

  it('screen_time_top_apps', () => {
    const db = setup();
    const sessions = Array.from({ length: 12 }, (_, i) =>
      session({ app: `App${i}`, bundleId: `com.example.app${i}`, start: NOW - 2 * HOUR, end: NOW - 2 * HOUR + (i + 1) * MIN }),
    );
    expect(recordSessions(db, sessions, NOW)).toBe(12);
    const t = screenTime(db, { from: NOW - DAY, to: NOW });
    expect(t.apps).toHaveLength(10);
    expect(t.apps.map((x) => x.minutes)).toEqual([12, 11, 10, 9, 8, 7, 6, 5, 4, 3]);
    expect(t.apps[0]).toEqual({ app: 'App11', bundleId: 'com.example.app11', minutes: 12 });
    expect(t.totalMinutes).toBe(78);
    expect(screenTime(db, { from: NOW - DAY, to: NOW }, 3).apps).toHaveLength(3);
  });

  it('prune_by_retention', () => {
    const db = setup();
    db.raw
      .prepare('INSERT INTO activity (app, bundle_id, title, started_at, ended_at) VALUES (?, ?, ?, ?, ?)')
      .run('Old', 'com.example.old', null, NOW - 100 * DAY, NOW - 100 * DAY + MIN);
    recordSessions(db, [session()], NOW);
    expect(expireActivity({ db, index: null, now: () => NOW }, NOW, 90)).toBe(1);
    expect(rows(db)).toHaveLength(1);
    expect(rows(db)[0].started_at).toBe(NOW - HOUR);
  });

  it('notification_stores_sessions', async () => {
    const b = brain();
    await ready(b);
    const now = Date.now();
    const before = b.written.length;
    const notify = (sessions: unknown[]) =>
      b.input.write(JSON.stringify({ jsonrpc: '2.0', method: 'activity.sessions', params: { sessions } }) + '\n');
    notify([{ app: 'Notes', bundleId: 'com.apple.Notes', title: 'Plan', start: now - 2 * MIN, end: now - MIN }]);
    await until(() => rows(b.ctx.db!).length === 1, 'session stored');
    // No reply to a notification.
    expect(b.written.slice(before).filter((m) => !m.method)).toEqual([]);
    expect(rows(b.ctx.db!)[0]).toMatchObject({ app: 'Notes', title: 'Plan' });
  });

  it('notification_drops_only_the_invalid_session', async () => {
    const b = brain();
    await ready(b);
    const now = Date.now();
    const ok = (app: string) => ({ app, bundleId: `com.example.${app.toLowerCase()}`, title: 'Plan', start: now - 2 * MIN, end: now - MIN });
    const sessions = [ok('A'), { ...ok('Bad'), title: '😀'.repeat(301) }, ok('C')];
    b.input.write(JSON.stringify({ jsonrpc: '2.0', method: 'activity.sessions', params: { sessions } }) + '\n');
    await until(() => rows(b.ctx.db!).length === 2, 'valid sessions stored');
    expect(rows(b.ctx.db!).map((r) => r.app).sort()).toEqual(['A', 'C']);
  });
});
