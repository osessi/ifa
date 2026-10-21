import { describe, expect, it } from 'vitest';
import { brainNotifications, graphNodeSchema, methods, notifications } from '../src/index';

const session = { app: 'Safari', bundleId: 'com.apple.Safari', title: 'Docs', start: 1000, end: 2000 };

describe('memory contracts', () => {
  it('memory_search_bounds', () => {
    const p = methods['memory.search'].params;
    expect(p.safeParse({ query: 'x'.repeat(501) }).success).toBe(false);
    expect(p.safeParse({ query: 'jean', limit: 0 }).success).toBe(false);
    expect(p.safeParse({ query: '' }).success).toBe(true);
    expect(p.safeParse({ query: 'jean', limit: 50, kinds: ['fact', 'episode'], when: 'mardi' }).success).toBe(true);
  });

  it('forget_targets_validated', () => {
    const p = methods['memory.forget'].params;
    expect(p.safeParse({ targets: [] }).success).toBe(false);
    expect(p.safeParse({ targets: [{ kind: 'activity', from: 10, to: 5 }] }).success).toBe(false);
    expect(p.safeParse({ targets: [{ kind: 'activity', from: 5, to: 10 }] }).success).toBe(true);
    const many = Array.from({ length: 501 }, (_, i) => ({ kind: 'episode', id: `e${i}` }));
    expect(p.safeParse({ targets: many }).success).toBe(false);
    expect(p.safeParse({ targets: many.slice(0, 500) }).success).toBe(true);
  });

  it('update_is_discriminated', () => {
    const p = methods['memory.update'].params;
    expect(p.safeParse({ kind: 'fact', id: 'x', patch: { name: 'A' } }).success).toBe(false);
    expect(p.safeParse({ kind: 'entity', id: 'x', patch: { entityKind: 'person' } }).success).toBe(true);
    expect(p.safeParse({ kind: 'fact', id: 'x', patch: { statement: 'Awa lives in Cotonou', validTo: null } }).success).toBe(true);
    expect(p.safeParse({ kind: 'episode', id: 'x', patch: { importance: 2 } }).success).toBe(false);
  });

  it('activity_session_bounds', () => {
    const p = notifications['activity.sessions'].params;
    expect(p.safeParse({ sessions: [session] }).success).toBe(true);
    expect(p.safeParse({ sessions: [{ ...session, title: null }] }).success).toBe(true);
    expect(p.safeParse({ sessions: [{ ...session, end: session.start }] }).success).toBe(false);
    expect(p.safeParse({ sessions: [{ ...session, title: 'x'.repeat(301) }] }).success).toBe(false);
    expect(p.safeParse({ sessions: Array.from({ length: 101 }, () => session) }).success).toBe(false);
    expect(p.safeParse({ sessions: [] }).success).toBe(false);
  });

  it('graph_node_id_format', () => {
    const node = {
      id: 'entity:3f2a-01',
      kind: 'entity',
      subkind: 'person',
      label: 'Awa',
      firstAt: 1,
      lastAt: 2,
      importance: 0.5,
      pinned: false,
      localOnly: false,
    };
    expect(graphNodeSchema.safeParse(node).success).toBe(true);
    expect(graphNodeSchema.safeParse({ ...node, id: 'fact:1' }).success).toBe(false);
    expect(graphNodeSchema.safeParse({ ...node, id: 'entity:' }).success).toBe(false);
    expect(graphNodeSchema.safeParse({ ...node, id: 'entity:a_b' }).success).toBe(false);
    expect(graphNodeSchema.safeParse({ ...node, id: `entity:${'a'.repeat(65)}` }).success).toBe(false);
    expect(graphNodeSchema.safeParse({ ...node, label: 'x'.repeat(121) }).success).toBe(false);
  });

  it('memory.changed is a brain notification with bounded id lists', () => {
    const p = brainNotifications['memory.changed'].params;
    expect(p.safeParse({ kinds: ['fact'], upserted: ['f1'], deleted: [], full: false }).success).toBe(true);
    expect(p.safeParse({ kinds: [], upserted: Array(501).fill('x'), deleted: [], full: false }).success).toBe(false);
  });

  it('memory.pressure carries numbers only', () => {
    const p = brainNotifications['memory.pressure'].params;
    const ok = { state: 'critical', reason: 'disk', freeDiskBytes: 1, dbBytes: 2, minFreeBytes: 3, maxDbBytes: null };
    expect(p.safeParse(ok).success).toBe(true);
    expect(p.safeParse({ ...ok, state: 'stalled' }).success).toBe(true);
    expect(p.safeParse({ ...ok, text: 'libère de la place' }).success).toBe(false);
    expect(p.safeParse({ ...ok, freeDiskBytes: -1 }).success).toBe(false);
  });
});
