import { join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { openDatabase, type Db } from '../src/db/open.js';
import { MemoryStore } from '../src/memory/store.js';
import { memoryGraphTool } from '../src/tools/memoryGraph.js';
import { TOOL_NAME_RE, createRegistry } from '../src/tools/registry.js';
import type { CoreClient, ToolCtx } from '../src/tools/types.js';
import { FakeModel } from './fakes/fakeModel.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const opened: Db[] = [];
afterEach(() => {
  for (const db of opened.splice(0)) db.close();
});

const HOUR = 3_600_000;
const PARIS = 'Europe/Paris'; // UTC+2 until 2026-10-25
// Wednesday 2026-10-21 15:00 in Paris.
const NOW = Date.UTC(2026, 9, 21, 13);
const CLEAN = { localOnly: false, tainted: false };
const ctx: ToolCtx = { turnId: 't', callId: 'c', signal: new AbortController().signal, taint: CLEAN, conversationId: 'x' };

type Reply = { opened: boolean; reason: 'locked' | 'cancelled' | 'unavailable' | null };

function setup(reply: Reply = { opened: true, reason: null }) {
  const db = openDatabase(join(tmp(), 'brain.db'), KEY_A);
  opened.push(db);
  const calls: { method: string; params: unknown }[] = [];
  const timeouts: (number | undefined)[] = [];
  const core = {
    request: async (method: string, params: unknown, opts?: { timeoutMs?: number }) => {
      calls.push({ method, params });
      timeouts.push(opts?.timeoutMs);
      return reply;
    },
  } as unknown as CoreClient;
  const model = new FakeModel([]);
  const memory = { db, index: null, embedder: () => null, kick: () => {} };
  const tool = memoryGraphTool({ core, fetch, settings: { get: () => null }, now: () => new Date(NOW), timeZone: PARIS }, memory);
  return { db, calls, timeouts, model, tool, store: new MemoryStore(db, () => NOW) };
}

describe('memory_open_graph', () => {
  it('opens_graph_without_focus', async () => {
    const { tool, calls, timeouts } = setup();
    expect(await tool.run(tool.input.parse({}), ctx)).toEqual({ opened: true, focused: false, reason: null, message: 'J’ouvre votre mémoire.' });
    expect(calls).toEqual([{ method: 'ui.show_memory', params: { view: 'graph' } }]);
    // Touch ID can keep the core 60 s: the request outlives it, the tool outlives the request.
    expect(timeouts[0]).toBeGreaterThan(60_000);
    expect(timeouts[0]).toBeLessThan(tool.timeoutMs!);
    expect(tool.risk).toBe('read');
    expect(tool.redactArgs).toBe(true);
    expect(tool.timeoutMs).toBe(75_000);
    expect(tool.summarize({})).toBe('J’ouvre votre mémoire.');
  });

  it('about_resolves_locally_to_focus', async () => {
    const { tool, calls, store, model } = setup();
    const id = store.insertEntity({ name: 'Awa', kind: 'person', aliases: [], seenAt: NOW - HOUR, ...CLEAN });
    const out = await tool.run(tool.input.parse({ about: 'Awa' }), ctx);
    expect(out).toMatchObject({ opened: true, focused: true });
    expect(calls).toEqual([{ method: 'ui.show_memory', params: { view: 'graph', focus: `entity:${id}` } }]);
    expect(model.requests).toHaveLength(0);
  });

  it('about_falls_back_to_an_episode', async () => {
    const { tool, calls, store } = setup();
    const id = store.createEpisode({
      ts: NOW - HOUR,
      endedAt: NOW - HOUR,
      source: 'conversation',
      title: 'Marché de Cotonou',
      content: 'Visite du marché de Cotonou',
      importance: 0.5,
      ...CLEAN,
      extraction: 'skipped',
    });
    expect(await tool.run(tool.input.parse({ about: 'Cotonou' }), ctx)).toMatchObject({ focused: true });
    expect(calls[0]!.params).toEqual({ view: 'graph', focus: `episode:${id}` });
  });

  it('about_unknown_opens_without_focus', async () => {
    const { tool, calls } = setup();
    expect(await tool.run(tool.input.parse({ about: 'Koffi' }), ctx)).toMatchObject({ opened: true, focused: false });
    expect(calls[0]!.params).toEqual({ view: 'graph' });
  });

  it('when_resolves_to_range', async () => {
    const { tool, calls } = setup();
    expect(await tool.run(tool.input.parse({ when: 'il y a deux jours' }), ctx)).toMatchObject({ focused: true });
    // Monday 00:00 to Tuesday 00:00, Paris time (UTC+2).
    const monday = Date.UTC(2026, 9, 19) - 2 * HOUR;
    expect(calls[0]!.params).toEqual({ view: 'graph', range: { from: monday, to: monday + 24 * HOUR } });
  });

  it('about_and_when_refused', () => {
    const { tool } = setup();
    expect(tool.input.safeParse({ about: 'Awa', when: 'hier' }).success).toBe(false);
    expect(tool.input.safeParse({ about: '' }).success).toBe(false);
    expect(tool.input.safeParse({ when: 'x'.repeat(101) }).success).toBe(false);
  });

  it('output_has_no_memory_text', async () => {
    const { tool, store } = setup();
    store.insertEntity({ name: 'Awa Dossou', kind: 'person', aliases: [], seenAt: NOW, ...CLEAN });
    const json = JSON.stringify(await tool.run(tool.input.parse({ about: 'Awa' }), ctx));
    expect(json).not.toContain('Awa');
    expect(json).not.toContain('Dossou');
    expect(json).not.toContain('entity:');
  });

  it('locked_reason_passed', async () => {
    const { tool } = setup({ opened: false, reason: 'locked' });
    expect(await tool.run(tool.input.parse({}), ctx)).toEqual({ opened: false, focused: false, reason: 'locked', message: 'Votre mémoire reste fermée.' });
  });

  it('tool_name_valid', () => {
    const { tool, db } = setup();
    expect(tool.name).toBe('memory_open_graph');
    expect(tool.name).toMatch(TOOL_NAME_RE);
    const names = createRegistry({
      core: {} as CoreClient,
      fetch,
      settings: { get: () => null },
      now: () => new Date(NOW),
      memory: { db, index: null, embedder: () => null, kick: () => {} },
    }).names();
    expect(names).toContain('memory_open_graph');
  });
});
