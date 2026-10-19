import { createHash } from 'node:crypto';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { openDatabase } from '../src/db/open.js';
import { appendAudit, computeHash, verifyAudit } from '../src/audit/log.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const open = () => openDatabase(join(tmp(), 'ifa.db'), KEY_A);

describe('audit log', () => {
  it('empty_log_verifies', () => {
    const db = open();
    expect(verifyAudit(db)).toEqual({ ok: true, brokenAt: null });
    db.close();
  });

  it('first_entry_chains_from_64_zeros_and_hash_formula', () => {
    const db = open();
    const e = appendAudit(db, { actor: 'user', action: 'x', payload: { a: 1 } });
    expect(e.prevHash).toBe('0'.repeat(64));
    const expected = createHash('sha256')
      .update(JSON.stringify(['0'.repeat(64), e.ts, 'user', 'x', '{"a":1}']))
      .digest('hex');
    expect(e.hash).toBe(expected);
    const e2 = appendAudit(db, { actor: 'user', action: 'y', payload: null });
    expect(e2.prevHash).toBe(e.hash);
    db.close();
  });

  it('hash_distinguishes_field_boundary_shifts', () => {
    const p = '0'.repeat(64);
    expect(computeHash(p, 1, 'ab', 'c', '{}')).not.toBe(computeHash(p, 1, 'a', 'bc', '{}'));
  });

  it('audit_chain_detects_tampering', () => {
    const db = open();
    for (const n of [1, 2, 3]) appendAudit(db, { actor: 'user', action: 'a', payload: { n } });
    expect(verifyAudit(db)).toEqual({ ok: true, brokenAt: null });
    db.raw.prepare("UPDATE audit_log SET payload_json = '{\"n\":99}' WHERE id = 2").run();
    expect(verifyAudit(db)).toEqual({ ok: false, brokenAt: 2 });
    db.close();
  });

  it('detects_broken_link_when_row_is_deleted', () => {
    const db = open();
    for (const n of [1, 2, 3]) appendAudit(db, { actor: 'user', action: 'a', payload: { n } });
    db.raw.prepare('DELETE FROM audit_log WHERE id = 2').run();
    expect(verifyAudit(db)).toEqual({ ok: false, brokenAt: 3 });
    db.close();
  });
});
