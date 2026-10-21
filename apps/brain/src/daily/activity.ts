import type { ActivitySpan } from '@ifa/protocol';
import type { Db } from '../db/open.js';
import { cleanText } from './repo.js';

// Screen time: foreground-app spans sent by the core (`activity.spans`). App name and duration only.

const DAY = 86_400_000;
/** Spans of the same app closer than this are one span (the core cuts the open span every 5 min). */
export const MERGE_GAP_MS = 30_000;
export const DEFAULT_RETENTION_DAYS = 90;

export interface ScreenTimeQuery {
  from: number;
  to: number;
  bundleId?: string;
}

export interface ScreenTime {
  totalMs: number;
  /** Most used first. */
  byApp: { name: string; bundleId: string; ms: number }[];
}

interface Row {
  id: number;
  bundle_id: string;
  app_name: string;
  start_at: number;
  end_at: number;
}

/** Stores spans (oldest first), extending the latest row when the same app goes on within `MERGE_GAP_MS`. */
export function recordSpans(db: Db, spans: readonly ActivitySpan[]): void {
  const last = db.raw.prepare('SELECT * FROM activity ORDER BY start_at DESC, id DESC LIMIT 1');
  const extend = db.raw.prepare('UPDATE activity SET end_at = MAX(end_at, ?), app_name = ? WHERE id = ?');
  const insert = db.raw.prepare('INSERT INTO activity (bundle_id, app_name, start_at, end_at) VALUES (?, ?, ?, ?)');
  db.raw.transaction(() => {
    for (const s of [...spans].sort((a, b) => a.start - b.start)) {
      const name = cleanText(s.name) || s.bundleId;
      const prev = last.get() as Row | undefined;
      if (prev && prev.bundle_id === s.bundleId && s.start >= prev.start_at && s.start - prev.end_at < MERGE_GAP_MS) {
        extend.run(s.end, name, prev.id);
      } else {
        insert.run(s.bundleId, name, s.start, s.end);
      }
    }
  })();
}

/** Time per app within `[from, to)` (spans clipped to the window). */
export function totals(rows: readonly ActivitySpan[], q: ScreenTimeQuery): ScreenTime {
  const apps = new Map<string, { name: string; bundleId: string; ms: number }>();
  let totalMs = 0;
  for (const r of rows) {
    if (q.bundleId !== undefined && r.bundleId !== q.bundleId) continue;
    const ms = Math.min(r.end, q.to) - Math.max(r.start, q.from);
    if (ms <= 0) continue;
    totalMs += ms;
    const app = apps.get(r.bundleId) ?? { name: r.name, bundleId: r.bundleId, ms: 0 };
    // The latest name wins (rows come oldest first).
    app.name = r.name;
    app.ms += ms;
    apps.set(r.bundleId, app);
  }
  return { totalMs, byApp: [...apps.values()].sort((a, b) => b.ms - a.ms) };
}

export function screenTime(db: Db, q: ScreenTimeQuery): ScreenTime {
  const rows = db.raw
    .prepare('SELECT bundle_id, app_name, start_at, end_at FROM activity WHERE start_at < ? AND end_at > ? ORDER BY start_at')
    .all(q.to, q.from) as Omit<Row, 'id'>[];
  return totals(
    rows.map((r) => ({ bundleId: r.bundle_id, name: r.app_name, start: r.start_at, end: r.end_at })),
    q,
  );
}

/** Removes spans that ended more than `retentionDays` before `now`. */
export function purgeActivity(db: Db, now: number, retentionDays: number): void {
  db.raw.prepare('DELETE FROM activity WHERE end_at < ?').run(now - retentionDays * DAY);
}
