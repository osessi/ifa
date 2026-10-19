import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { openDatabase } from '../src/db/open.js';
import { getSetting, setSetting } from '../src/settings/store.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();

describe('settings', () => {
  it('settings_roundtrip', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    setSetting(db, 'orb.position', { x: 10, y: 20 });
    expect(getSetting(db, 'orb.position')).toEqual({ x: 10, y: 20 });
    setSetting(db, 'orb.position', { x: 1, y: 2 });
    expect(getSetting(db, 'orb.position')).toEqual({ x: 1, y: 2 });
    expect(getSetting(db, 'missing')).toBeNull();
    db.close();
  });

  it('set_setting_appends_audit_row', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    setSetting(db, 'a', 1);
    const rows = db.raw.prepare('SELECT actor, action FROM audit_log').all();
    expect(rows).toEqual([{ actor: 'system', action: 'settings.set' }]);
    db.close();
  });
});
