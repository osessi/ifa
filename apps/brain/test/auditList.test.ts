import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { methods } from '@ifa/protocol';
import { openDatabase } from '../src/db/open.js';
import { appendAudit } from '../src/audit/log.js';
import { listAudit } from '../src/audit/list.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const open = () => openDatabase(join(tmp(), 'ifa.db'), KEY_A);

describe('audit.list', () => {
  it('audit_list_pages_without_payload', () => {
    const db = open();
    appendAudit(db, { actor: 'user', action: 'agent.ask', payload: { turnId: 't', trigger: 'voice', length: 12 } });
    appendAudit(db, {
      actor: 'agent',
      action: 'tool.decision',
      payload: { tool: 'send_message', risk: 'external', decision: 'confirm', outcome: 'approved', trigger: 'voice', args: { text: 'secret words' } },
    });
    appendAudit(db, { actor: 'agent', action: 'tool.decision', payload: { tool: 'pay', risk: 'financial', decision: 'deny', reason: 'denied_tool', trigger: 'text' } });
    appendAudit(db, { actor: 'agent', action: 'tool.result', payload: { callId: 'c', status: 'ok', durationMs: 3 } });

    const first = listAudit(db, { limit: 2 });
    expect(first.rows.map((r) => r.id)).toEqual([4, 3]);
    expect(first.rows[1]).toEqual({ id: 3, ts: first.rows[1].ts, actor: 'agent', action: 'tool.decision', tool: 'pay', trigger: 'text', outcome: 'denied', risk: 'financial' });
    expect(first.rows[0]).toMatchObject({ action: 'tool.result', tool: null, outcome: 'ok' });
    expect(first.next).toBe(3);

    const second = listAudit(db, { before: first.next!, limit: 2 });
    expect(second.rows.map((r) => r.id)).toEqual([2, 1]);
    expect(second.rows[0]).toMatchObject({ tool: 'send_message', outcome: 'approved', trigger: 'voice', risk: 'external' });
    expect(second.next).toBeNull();

    const all = JSON.stringify([first, second]);
    for (const leak of ['secret words', 'args', 'payload', 'hash', 'turnId', 'length']) expect(all).not.toContain(leak);
    expect(methods['audit.list'].result.safeParse(first).success).toBe(true);
    db.close();
  });

  it('keeps only short string codes from a payload', () => {
    const db = open();
    appendAudit(db, { actor: 'agent', action: 'tool.decision', payload: { tool: 'x'.repeat(200), trigger: 42, outcome: { a: 1 } } });
    db.raw.prepare("INSERT INTO audit_log (ts, actor, action, payload_json, prev_hash, hash) VALUES (1, 'a', 'b', 'not json', '', '')").run();
    const { rows } = listAudit(db, {});
    expect(rows.map((r) => [r.tool, r.trigger, r.outcome])).toEqual([
      [null, null, null],
      [null, null, null],
    ]);
    db.close();
  });

  it('bounds its params', () => {
    const p = methods['audit.list'].params;
    expect(p.safeParse({}).success).toBe(true);
    expect(p.safeParse({ limit: 0 }).success).toBe(false);
    expect(p.safeParse({ limit: 201 }).success).toBe(false);
    expect(p.safeParse({ before: -1 }).success).toBe(false);
  });
});
