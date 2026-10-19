import type { Db } from '../db/open.js';
import { appendAudit } from '../audit/log.js';

/** Returns the stored JSON value, or null when the key is absent. */
export function getSetting(db: Db, key: string): unknown {
  const row = db.raw.prepare('SELECT value_json FROM settings WHERE key = ?').get(key) as
    | { value_json: string }
    | undefined;
  return row ? JSON.parse(row.value_json) : null;
}

/** Upserts a setting and appends an audit row, atomically. Only the key is audited, not the value. */
export function setSetting(db: Db, key: string, value: unknown): void {
  db.raw.transaction(() => {
    db.raw
      .prepare(
        `INSERT INTO settings (key, value_json, updated_at) VALUES (?, ?, ?)
         ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at`,
      )
      .run(key, JSON.stringify(value ?? null), Date.now());
    appendAudit(db, { actor: 'system', action: 'settings.set', payload: { key } });
  })();
}
