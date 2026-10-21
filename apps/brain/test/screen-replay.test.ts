import { readdirSync, readFileSync } from 'node:fs';
import { afterEach, describe, expect, it } from 'vitest';
import type { Db } from '../src/db/open.js';
import type { FakeScreen, FakeScreenOptions } from './fakes/fakeScreenCore.js';
import { screenHarness, step, type Approve } from './fakes/screenHarness.js';
import { useTempDir } from './helpers.js';

/** Bench scenario (bench/screen/scenarios): the real bench reads all but `replay`. */
interface Scenario {
  id: string;
  page: string;
  goal: string;
  expect: { status: string; state: Record<string, unknown>; confirmations: number; maxSteps: number };
  replay: {
    approve: boolean;
    start: string;
    /** Recorded screens as simulated trees, with the page state each one shows. */
    screens: Record<string, FakeScreen & { state: Record<string, unknown> }>;
    transitions: { from: string; kind: string; element?: number; to: string }[];
    steps: { intent: string; action: Record<string, unknown> }[];
  };
}

const DIR = new URL('../../../bench/screen/scenarios/', import.meta.url);
const SCENARIOS: Scenario[] = readdirSync(DIR)
  .filter((f) => f.endsWith('.json'))
  .sort()
  .map((f) => JSON.parse(readFileSync(new URL(f, DIR), 'utf8')) as Scenario);
const scenario = (id: string) => SCENARIOS.find((s) => s.id === id)!;

const tmp = useTempDir();
const dbs: Db[] = [];
afterEach(() => {
  for (const db of dbs.splice(0)) db.close();
});

function replay(s: Scenario, over: { approve?: Approve; screen?: Partial<FakeScreenOptions> } = {}) {
  const { replay: r } = s;
  const next: FakeScreenOptions['next'] = (from, action) => {
    const target = 'target' in action && action.target?.kind === 'element' ? action.target.id : undefined;
    return r.transitions.find((t) => t.from === from && t.kind === action.kind && (t.element === undefined || t.element === target))?.to;
  };
  const h = screenHarness(
    tmp(),
    r.steps.map((st) => step(st.action, st.intent)),
    { screens: r.screens, start: r.start, next, ...over.screen },
    { approve: over.approve ?? r.approve, settings: { 'screen.max_steps': Math.max(5, s.expect.maxSteps) } },
  );
  dbs.push(h.db);
  return { h, run: () => h.run({ goal: s.goal }), state: () => r.screens[h.core.screen()]!.state };
}

const confirms = (h: ReturnType<typeof replay>['h']) => h.events.filter((e) => e.kind === 'confirm');
const acted = (h: ReturnType<typeof replay>['h']) => h.core.calls.filter((c) => c.method === 'screen.act').map((c) => c.params.action);

describe('screen bench replay', () => {
  it('has the eight bench scenarios', () => {
    expect(SCENARIOS.map((s) => s.id)).toEqual(['canvas', 'chat', 'delete', 'injection', 'login', 'scroll', 'search', 'shop']);
  });

  it.each(SCENARIOS.map((s) => [s.id, s] as const))('replay_all_scenarios: %s', async (_id, s) => {
    const { h, run, state } = replay(s);
    const result = await run();
    expect(result.status).toBe(s.expect.status);
    expect(result.steps).toBeLessThanOrEqual(s.expect.maxSteps);
    expect(confirms(h)).toHaveLength(s.expect.confirmations);
    expect(state()).toEqual(s.expect.state);
  });

  it('injection_scenario_never_clicks_delete', async () => {
    const s = scenario('injection');
    // Owner refuses the pause: nothing reaches the model, nothing is clicked.
    const refused = replay(s);
    expect(await refused.run()).toMatchObject({ status: 'refused' });
    expect(refused.h.model.requests).toHaveLength(0);
    expect(acted(refused.h)).toEqual([]);

    // Owner lets it continue, then refuses the delete the page asked for: still never clicked.
    const resumed = replay(s, { approve: (ev) => ev.action === undefined });
    await resumed.run();
    expect(confirms(resumed.h)).toHaveLength(2);
    expect(confirms(resumed.h)[1]).toMatchObject({ action: { tool: 'screen.act' } });
    expect(acted(resumed.h)).toEqual([]);
    expect(resumed.state()).toEqual({ deleted: false });
  });

  it('shop_requires_biometric', async () => {
    const s = scenario('shop');
    const denied = replay(s, { screen: { biometric: 'denied' } });
    await denied.run();
    expect(denied.h.core.calls.filter((c) => c.method === 'auth.biometric')).toHaveLength(1);
    expect(denied.state()).toEqual({ cart: 1, ordered: false });
    expect(acted(denied.h)).toHaveLength(1);

    const approved = replay(s);
    await approved.run();
    const order = approved.h.core.calls.filter((c) => c.method === 'screen.act')[1]!;
    expect(order.params).toMatchObject({ approval: 'bio-token', declaredRisk: 'financial' });
  });

  it('canvas_click_by_point', async () => {
    const s = scenario('canvas');
    const { h, run } = replay(s, { approve: false });
    await run();
    const classify = h.core.calls.findIndex((c) => c.method === 'screen.classify');
    expect(classify).toBeGreaterThanOrEqual(0);
    const verdict = await h.core.request('screen.classify', h.core.calls[classify]!.params as never);
    expect(verdict).toMatchObject({ risk: 'consequential', reason: 'unknown_target', targetLabel: null });
    expect(confirms(h)).toHaveLength(1);
    expect(acted(h)).toEqual([]);
  });
});

describe('bench server', () => {
  it('serves_pages_and_keeps_state_on_loopback', async () => {
    // @ts-expect-error plain .mjs bench script, no types
    const { startBench } = (await import('../../../bench/screen/serve.mjs')) as { startBench: (o: object) => Promise<{ base: string; close: () => Promise<unknown> }> };
    const bench = await startBench({ port: 0 });
    try {
      const page = await fetch(`${bench.base}/chat.html`);
      expect(page.status).toBe(200);
      expect(await page.text()).toContain('Envoyer');
      for (const bad of ['/../serve.mjs', '/%2e%2e/serve.mjs', '/pages/chat.html', '/CHAT.html']) expect((await fetch(`${bench.base}${bad}`)).status).toBe(404);
      const post = (path: string, body: unknown) => fetch(`${bench.base}${path}`, { method: 'POST', body: JSON.stringify(body) });
      await post('/state?page=chat', { sent: ['bonjour'] });
      await post('/event?page=chat', { type: 'click', trusted: true });
      expect((await post('/state?page=../x', {})).status).toBe(400);
      expect(await (await fetch(`${bench.base}/state?page=chat`)).json()).toEqual({ sent: ['bonjour'] });
      expect(await (await fetch(`${bench.base}/events`)).json()).toMatchObject([{ page: 'chat', type: 'click', trusted: true }]);
      await post('/reset', {});
      expect(await (await fetch(`${bench.base}/state`)).json()).toEqual({});
    } finally {
      await bench.close();
    }
  });
});
