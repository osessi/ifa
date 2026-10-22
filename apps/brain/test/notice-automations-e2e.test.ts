import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import type { CompleteRequest, CompleteResult } from '../src/models/types.js';
import { FakeModel, say } from './fakes/fakeModel.js';
import { DEEPSEEK, ECO, HARDWARE, brainHarness, until, type Brain } from './fakes/brainRpc.js';
import { KEY_A, useTempDir } from './helpers.js';

// A core banner (step 5) → triage → the deliverer → the event matcher → an owner-absent, tainted event turn.

const tmp = useTempDir();
const { brain, ready } = brainHarness(tmp);
const OWNER = 'quand je reçois un message WhatsApp d’Awa, résume-le-moi';
const banner = (at = Date.now()) => ({ source: 'whatsapp', at, title: 'Awa', subtitle: null, body: 'Rendez-vous à 15 h' });

const triaged: CompleteResult = { text: JSON.stringify({ items: [{ id: '1', category: 'client' }] }), toolCalls: [], usage: { inputTokens: 1, outputTokens: 1 }, finish: 'stop' };
/** Answers the agent's event turn with a summary, any other call (triage, routing) with a triage answer. */
const model = (opts: ConstructorParameters<typeof FakeModel>[1] = {}) =>
  new FakeModel([], { ...opts, otherwise: (req: CompleteRequest) => (JSON.stringify(req.messages).includes('résume-le-moi') ? say('Awa arrive à 15 h.') : triaged) });
const eventTurns = (m: FakeModel) => m.requests.filter((r) => JSON.stringify(r.messages).includes('résume-le-moi'));

function addAutomation(b: Brain) {
  return b.ctx.daily!.createAutomation({
    title: 'Messages d’Awa',
    instruction: OWNER,
    schedule: null,
    on: { kind: 'notice', source: 'whatsapp', from: 'awa', importantOnly: false },
    turnId: null,
  });
}
const sendBanner = (b: Brain) => b.input.write(JSON.stringify({ jsonrpc: '2.0', method: 'notice.banner', params: banner() }) + '\n');
const routed = (b: Brain) =>
  (b.ctx.db!.raw.prepare("SELECT payload_json FROM audit_log WHERE action = 'notice.routed'").all() as { payload_json: string }[]).map((r) => JSON.parse(r.payload_json));
const triggers = (b: Brain) => (b.ctx.db!.raw.prepare('SELECT trigger FROM conversations').all() as { trigger: string }[]).map((r) => r.trigger);

describe('notice automations end to end', () => {
  it('banner_fires_event_turn_tainted_with_wrapped_sender', async () => {
    const cloud = model();
    const b = brain({ cloud: { [DEEPSEEK]: cloud } });
    await ready(b);
    // WhatsApp is local-only by default; the owner allowed it online.
    expect((await b.call('settings.set', { key: 'privacy.sources', value: { whatsapp: 'online' } })).result).toEqual({ ok: true });
    addAutomation(b);
    sendBanner(b);
    await until(() => eventTurns(cloud).length > 0, 'event turn');
    const text = JSON.stringify(eventTurns(cloud)[0]!.messages);
    // The banner's sender reaches the turn only inside the untrusted wrapper of its source.
    expect(text).toMatch(/donnees-externes source=\\"whatsapp\\"[^<]*Awa/);
    expect(triggers(b)).toContain('event');
    expect(routed(b)[0]).toMatchObject({ source: 'whatsapp', route: expect.not.stringMatching(/^dropped$/) });
  });

  it('refused_source_banner_never_fires', async () => {
    const cloud = model();
    const b = brain({ cloud: { [DEEPSEEK]: cloud } });
    await ready(b);
    addAutomation(b);
    expect((await b.call('settings.set', { key: 'privacy.sources', value: { whatsapp: 'refuse' } })).result).toEqual({ ok: true });
    sendBanner(b);
    await until(() => routed(b).length === 1, 'routed');
    expect(routed(b)[0]).toMatchObject({ source: 'whatsapp', route: 'dropped', reason: 'refused' });
    for (let i = 0; i < 50; i++) await new Promise((r) => setImmediate(r));
    expect(eventTurns(cloud)).toEqual([]);
    expect(triggers(b)).not.toContain('event');
  });

  it('local_only_source_banner_runs_on_the_local_model_only', async () => {
    const cloud = model();
    const local = Object.assign(model({ kind: 'local' }), { load: async () => {}, unload: async () => {} });
    const b = brain({ cloud: { [DEEPSEEK]: cloud }, createLocal: () => local });
    expect((await b.call('brain.init', { dbPath: join(tmp(), 'ifa.db'), dbKeyHex: KEY_A, hardware: HARDWARE, modelsDir: join(tmp(), 'models') })).result).toEqual({ ok: true });
    expect((await b.call('settings.set', { key: 'models.roles', value: ECO })).result).toEqual({ ok: true });
    for (let i = 0; i < 100 && (await b.call('models.status')).result.local?.state !== 'ready'; i++) await new Promise((r) => setTimeout(r, 10));
    // WhatsApp's default policy: local only.
    addAutomation(b);
    sendBanner(b);
    await until(() => eventTurns(local).length > 0, 'local event turn');
    // Neither the triage nor the event turn sent the banner online.
    expect(cloud.requests.some((r) => JSON.stringify(r.messages).includes('Awa'))).toBe(false);
  });
});
