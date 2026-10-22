import { closeSync, mkdirSync, openSync, ftruncateSync } from 'node:fs';
import { join } from 'node:path';
import { PassThrough } from 'node:stream';
import { describe, expect, it, vi } from 'vitest';
import type { AgentEventMessage } from '@ifa/protocol';
import { registerHandlers } from '../src/handlers.js';
import { RpcServer } from '../src/rpc/server.js';
import { LOCAL_MODELS } from '../src/models/local/tiers.js';
import {
  ANTHROPIC,
  DEEPSEEK,
  ECO,
  HARDWARE,
  PREMIUM,
  brainHarness,
  finished,
  inOrder,
  label,
  ofTurn,
  tick,
  until,
} from './fakes/brainRpc.js';
import { FakeModel, callTools, say, type FakeStep } from './fakes/fakeModel.js';
import { fakeScreenCore } from './fakes/fakeScreenCore.js';
import { step } from './fakes/screenHarness.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();

const { brain, ready } = brainHarness(tmp);

describe('agent RPC', () => {
  it('ask_returns_turn_id_then_events', async () => {
    const cloud = new FakeModel([callTools({ name: 'time_now', args: {} }), say('Il est 10 h.')]);
    const b = brain({ cloud: { [DEEPSEEK]: cloud } });
    await ready(b);
    const before = b.written.length;
    const res = await b.call('agent.ask', { text: 'quelle heure est-il ?', trigger: 'text' });
    const { turnId } = res.result;
    expect(typeof turnId).toBe('string');
    // La réponse part avant tout événement du tour.
    const firstEvent = b.written.findIndex((m, i) => i >= before && m.method === 'agent.event');
    const response = b.written.findIndex((m, i) => i >= before && m.id === res.id);
    expect(firstEvent === -1 || response < firstEvent).toBe(true);
    await until(finished(b, turnId), 'fin du tour');
    const labels = ofTurn(b, turnId).map(label);
    expect(inOrder(labels, ['state routing', 'route', 'state thinking', 'tool time_now ok', 'text', 'done'])).toBe(true);
    expect(labels.at(-1)).toBe('done');
    const done = ofTurn(b, turnId).at(-1)!;
    expect(done).toMatchObject({ kind: 'done', text: 'Il est 10 h.', show: true, speak: true });
    expect(typeof (done as { conversationId: string }).conversationId).toBe('string');
  });

  it('confirm_round_trip', async () => {
    const home = join(tmp(), 'home');
    const path = `${home}/Documents/rapport.pdf`;
    const cloud = new FakeModel([callTools({ name: 'files_open', args: { path } }), say('C’est ouvert.')]);
    const b = brain({
      home,
      cloud: { [DEEPSEEK]: cloud },
      onConfirm: (ev, br) => void br.call('agent.confirm', { requestId: ev.requestId, approved: true }),
    });
    await ready(b);
    const { turnId } = (await b.call('agent.ask', { text: 'ouvre le rapport', trigger: 'text' })).result;
    await until(finished(b, turnId), 'fin du tour');
    const events = ofTurn(b, turnId);
    const confirm = events.find((e) => e.kind === 'confirm')!;
    expect(confirm).toMatchObject({ tool: 'files_open' });
    expect(events).toContainEqual(expect.objectContaining({ kind: 'confirm_closed', requestId: (confirm as any).requestId, outcome: 'approved' }));
    expect(b.coreCalls.filter((c) => c.method === 'system.open')).toEqual([
      { method: 'system.open', params: { target: { kind: 'path', path } } },
    ]);
    expect(events.at(-1)).toMatchObject({ kind: 'done', text: 'C’est ouvert.' });
    // Une demande déjà close : faux.
    expect((await b.call('agent.confirm', { requestId: (confirm as any).requestId, approved: true })).result).toEqual({ ok: false });
  });

  it('unanswered_confirmation_refused_after_60s', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] });
    const home = join(tmp(), 'home');
    const path = `${home}/Documents/rapport.pdf`;
    const cloud = new FakeModel([callTools({ name: 'files_open', args: { path } }), say('Je ne l’ai pas ouvert.')]);
    const b = brain({ home, cloud: { [DEEPSEEK]: cloud } });
    await ready(b);
    const { turnId } = (await b.call('agent.ask', { text: 'ouvre le rapport', trigger: 'text' })).result;
    await until(() => ofTurn(b, turnId).some((e) => e.kind === 'confirm'), 'demande de confirmation');
    await vi.advanceTimersByTimeAsync(59_000);
    expect(ofTurn(b, turnId).some((e) => e.kind === 'confirm_closed')).toBe(false);
    await vi.advanceTimersByTimeAsync(1_000);
    await until(finished(b, turnId), 'fin du tour');
    expect(ofTurn(b, turnId)).toContainEqual(expect.objectContaining({ kind: 'confirm_closed', outcome: 'timeout' }));
    expect(b.coreCalls.some((c) => c.method === 'system.open')).toBe(false);
  });

  it('restart_does_not_replay_pending_action', async () => {
    const home = join(tmp(), 'home');
    const dbPath = join(tmp(), 'ifa.db');
    const path = `${home}/Documents/vieux.txt`;
    const first = brain({ home, cloud: { [DEEPSEEK]: new FakeModel([callTools({ name: 'files_trash', args: { path } })]) } });
    expect((await first.init(dbPath)).result).toEqual({ ok: true });
    await first.call('settings.set', { key: 'models.roles', value: ECO });
    const { turnId } = (await first.call('agent.ask', { text: 'jette vieux.txt', trigger: 'text' })).result;
    await until(() => ofTurn(first, turnId).some((e) => e.kind === 'confirm'), 'demande de confirmation');

    // Le cerveau « relancé » sur la même base : rien n'est rejoué.
    const second = brain({ home, cloud: { [DEEPSEEK]: new FakeModel() } });
    expect((await second.init(dbPath)).result).toEqual({ ok: true });
    for (let i = 0; i < 50; i++) await tick();
    expect(second.coreCalls.filter((c) => c.method.startsWith('system.'))).toEqual([]);
    expect(second.events).toEqual([]);
    expect(first.coreCalls.some((c) => c.method === 'system.trash')).toBe(false);
  });

  it('new_ask_cancels_previous', async () => {
    const cloud = new FakeModel([() => new Promise(() => {}), say('Deuxième.')]);
    const b = brain({ cloud: { [DEEPSEEK]: cloud } });
    await ready(b);
    const first = (await b.call('agent.ask', { text: 'raconte une longue histoire', trigger: 'text' })).result.turnId;
    await until(() => ofTurn(b, first).some((e) => e.kind === 'state' && e.state === 'thinking'), 'premier tour en cours');
    const second = (await b.call('agent.ask', { text: 'non, quelle heure ?', trigger: 'voice' })).result.turnId;
    expect(second).not.toBe(first);
    await until(finished(b, second), 'fin du second tour');
    expect(ofTurn(b, first).at(-1)).toMatchObject({ kind: 'error', code: 'cancelled' });
    expect(ofTurn(b, first).some((e) => e.kind === 'done')).toBe(false);
    expect(ofTurn(b, second).at(-1)).toMatchObject({ kind: 'done', text: 'Deuxième.' });
    // Un seul tour à la fois : le second n'annonce que `state routing` avant la fin du premier.
    const firstEnd = b.events.lastIndexOf(ofTurn(b, first).at(-1)!);
    const secondRoute = b.events.findIndex((e) => e.turnId === second && e.kind === 'route');
    expect(firstEnd).toBeLessThan(secondRoute);
    expect(ofTurn(b, second).filter((e) => e.kind === 'state' && e.state === 'routing')).toHaveLength(1);
  });

  it('turns_run_one_at_a_time', async () => {
    // Premier tour bloqué dans un outil (réponse du cœur retardée, non annulable) : le second
    // attend sa fin (messages enregistrés) avant de commencer.
    let release!: () => void;
    const held = new Promise<void>((r) => (release = r));
    const cloud = new FakeModel([callTools({ name: 'files_search', args: { query: 'rapport' } }), say('Second.')]);
    const b = brain({ cloud: { [DEEPSEEK]: cloud }, core: { 'system.search': () => held.then(() => ({ items: [] })) } });
    await ready(b);
    const first = (await b.call('agent.ask', { text: 'cherche le rapport', trigger: 'text' })).result.turnId;
    await until(() => b.coreCalls.some((c) => c.method === 'system.search'), 'outil en cours');
    const second = (await b.call('agent.ask', { text: 'laisse tomber', trigger: 'text' })).result.turnId;
    for (let i = 0; i < 50; i++) await tick();
    // En attente : seulement `state routing`, annoncé dès la demande.
    expect(ofTurn(b, second).map(label)).toEqual(['state routing']);
    release();
    await until(finished(b, second), 'fin du second tour');
    expect(ofTurn(b, first).at(-1)).toMatchObject({ kind: 'error', code: 'cancelled' });
    expect(ofTurn(b, second).at(-1)).toMatchObject({ kind: 'done', text: 'Second.' });
    // Le second tour a repris l'historique enregistré du premier (même conversation).
    const messages = cloud.requests[1]!.messages;
    expect(messages.filter((m) => m.role === 'user')).toHaveLength(2);
  });

  it('cancel_stops_the_turn', async () => {
    const cloud = new FakeModel([() => new Promise(() => {})]);
    const b = brain({ cloud: { [DEEPSEEK]: cloud } });
    await ready(b);
    const { turnId } = (await b.call('agent.ask', { text: 'raconte', trigger: 'text' })).result;
    await until(() => ofTurn(b, turnId).some((e) => e.kind === 'state' && e.state === 'thinking'), 'tour en cours');
    expect((await b.call('agent.cancel', { turnId })).result).toEqual({ ok: true });
    await until(finished(b, turnId), 'fin du tour');
    expect(ofTurn(b, turnId).at(-1)).toMatchObject({ kind: 'error', code: 'cancelled' });
  });

  it('ask_audited_without_text', async () => {
    const b = brain({ cloud: { [DEEPSEEK]: new FakeModel([say('Bonjour.')]) } });
    await ready(b);
    const text = 'mon secret très personnel';
    const { turnId } = (await b.call('agent.ask', { text, trigger: 'shortcut' })).result;
    await until(finished(b, turnId), 'fin du tour');
    const rows = b.ctx.db!.raw.prepare("SELECT actor, payload_json FROM audit_log WHERE action = 'agent.ask'").all() as {
      actor: string;
      payload_json: string;
    }[];
    expect(rows).toHaveLength(1);
    expect(rows[0]!.actor).toBe('user');
    expect(JSON.parse(rows[0]!.payload_json)).toEqual({ turnId, trigger: 'shortcut', length: text.length });
    const all = b.ctx.db!.raw.prepare('SELECT payload_json FROM audit_log').all() as { payload_json: string }[];
    expect(all.some((r) => r.payload_json.includes('secret'))).toBe(false);
    expect((await b.call('audit.verify')).result).toEqual({ ok: true, brokenAt: null });
  });

  it('triggers_rpc_through_the_bus', async () => {
    const b = brain({ cloud: { [DEEPSEEK]: new FakeModel([say('Voici le résumé.')]) } });
    await ready(b);
    const hotkeys = [{ id: 'brief', accelerator: 'Alt+Shift+B', action: { kind: 'instruction', text: 'Résume ma journée' } }];
    await b.call('settings.set', { key: 'triggers.hotkeys', value: hotkeys });
    const config = (await b.call('triggers.config', {})).result;
    expect(config.hotkeys).toEqual([{ id: 'brief', accelerator: 'Alt+Shift+B', action: { kind: 'instruction' } }]);
    expect(JSON.stringify(config)).not.toContain('Résume');
    expect((await b.call('triggers.fire', { source: 'tap', ruleId: 'brief' })).result).toEqual({ ok: false, reason: 'unknown_rule' });
    expect((await b.call('triggers.fire', { source: 'hotkey', ruleId: 'brief' })).result).toEqual({ ok: true });
    await until(() => b.events.some((e) => e.kind === 'done'), 'fin du tour');
    expect(b.events.find((e) => e.kind === 'state' && e.trigger)).toMatchObject({ state: 'routing', trigger: 'hotkey' });
  });

  it('done_carries_reply_channels', async () => {
    const b = brain({ cloud: { [DEEPSEEK]: new FakeModel([say('Un.'), say('Deux.')]) } });
    await ready(b);
    await b.call('settings.set', { key: 'agent.reply_text', value: false });
    const t1 = (await b.call('agent.ask', { text: 'un', trigger: 'text' })).result.turnId;
    await until(finished(b, t1), 'fin du tour');
    expect(ofTurn(b, t1).at(-1)).toMatchObject({ kind: 'done', show: false, speak: true });
    await b.call('settings.set', { key: 'agent.reply_text', value: true });
    await b.call('settings.set', { key: 'agent.reply_voice', value: false });
    const t2 = (await b.call('agent.ask', { text: 'deux', trigger: 'text' })).result.turnId;
    await until(finished(b, t2), 'fin du tour');
    expect(ofTurn(b, t2).at(-1)).toMatchObject({ kind: 'done', show: true, speak: false });
  });

  it('done_listener_receives_turn', async () => {
    const b = brain({ cloud: { [DEEPSEEK]: new FakeModel([say('Voilà.')]) } });
    await ready(b);
    const seen: [string, string, string, boolean][] = [];
    b.ctx.agent!.onDone((turnId, text, trigger, speechUnsafe) => seen.push([turnId, text, trigger, speechUnsafe]));
    const { turnId } = (await b.call('agent.ask', { text: 'vas-y', trigger: 'voice' })).result;
    await until(finished(b, turnId), 'fin du tour');
    expect(seen).toEqual([[turnId, 'Voilà.', 'voice', false]]);
  });

  it('roles_change_rebuilds_clients', async () => {
    const deepseek = new FakeModel([say('DeepSeek.')]);
    const anthropic = new FakeModel([say('Claude.')]);
    const b = brain({ cloud: { [DEEPSEEK]: deepseek, [ANTHROPIC]: anthropic } });
    await ready(b);
    const t1 = (await b.call('agent.ask', { text: 'un', trigger: 'text' })).result.turnId;
    await until(finished(b, t1), 'fin du tour');
    expect(ofTurn(b, t1).at(-1)).toMatchObject({ kind: 'done', text: 'DeepSeek.' });
    await b.call('settings.set', { key: 'models.roles', value: PREMIUM });
    const t2 = (await b.call('agent.ask', { text: 'deux', trigger: 'text' })).result.turnId;
    await until(finished(b, t2), 'fin du tour');
    expect(ofTurn(b, t2).at(-1)).toMatchObject({ kind: 'done', text: 'Claude.' });
    expect(ofTurn(b, t2).find((e) => e.kind === 'route')).toMatchObject({ role: 'general' });
    expect(b.created.map((c) => c.provider)).toEqual(['deepseek', 'anthropic']);
  });

  it('secrets_changed_refetches_key', async () => {
    const b = brain({ cloud: { [DEEPSEEK]: new FakeModel([say('Un.'), say('Deux.')]) } });
    await ready(b);
    const t1 = (await b.call('agent.ask', { text: 'un', trigger: 'text' })).result.turnId;
    await until(finished(b, t1), 'fin du tour');
    const asked = () => b.coreCalls.filter((c) => c.method === 'secrets.get' && c.params.name === 'provider.deepseek.api_key').length;
    const before = asked();
    b.input.write(JSON.stringify({ jsonrpc: '2.0', method: 'secrets.changed', params: { name: 'provider.deepseek.api_key' } }) + '\n');
    const t2 = (await b.call('agent.ask', { text: 'deux', trigger: 'text' })).result.turnId;
    await until(finished(b, t2), 'fin du tour');
    expect(asked()).toBeGreaterThan(before);
    expect(ofTurn(b, t2).at(-1)).toMatchObject({ kind: 'done', text: 'Deux.' });
  });

  it('system_timezone_sets_the_process_zone', async () => {
    const b = brain({ cloud: {} });
    await ready(b);
    const before = process.env.TZ;
    try {
      b.input.write(JSON.stringify({ jsonrpc: '2.0', method: 'system.timezone', params: { tz: 'Asia/Tokyo', at: 1 } }) + '\n');
      await until(() => process.env.TZ === 'Asia/Tokyo', 'zone adopted');
    } finally {
      if (before === undefined) delete process.env.TZ;
      else process.env.TZ = before;
    }
  });

  it('turn_failure_becomes_error_event', async () => {
    const b = brain({ cloud: { [DEEPSEEK]: new FakeModel([say('jamais')]) } });
    await ready(b);
    // Base en échec à l'ouverture de la conversation : `runTurn` rejette avant sa boucle.
    const raw = b.ctx.db!.raw;
    const prepare = raw.prepare.bind(raw);
    const spy = vi.spyOn(raw, 'prepare').mockImplementation(((sql: string) => {
      if (sql.includes('FROM conversations')) throw new Error('disque plein');
      return prepare(sql);
    }) as typeof raw.prepare);
    const logged: string[] = [];
    const stderr = vi.spyOn(process.stderr, 'write').mockImplementation((c: unknown) => {
      logged.push(String(c));
      return true;
    });
    const { turnId } = (await b.call('agent.ask', { text: 'salut', trigger: 'text' })).result;
    await until(finished(b, turnId), 'fin du tour');
    spy.mockRestore();
    stderr.mockRestore();
    // Jamais le message de l'erreur : seulement son type.
    expect(logged.join('')).not.toContain('disque plein');
    expect(ofTurn(b, turnId).at(-1)).toMatchObject({ kind: 'error', code: 'internal' });
  });

  it('undo_after_trash', async () => {
    const home = join(tmp(), 'home');
    const path = `${home}/Documents/vieux.txt`;
    const cloud = new FakeModel([callTools({ name: 'files_trash', args: { path } }), say('C’est à la corbeille.')]);
    const b = brain({
      home,
      cloud: { [DEEPSEEK]: cloud },
      // Le cœur émet le jeton au clic et le joint à `agent.confirm`.
      onConfirm: (ev, br) => void br.call('agent.confirm', { requestId: ev.requestId, approved: true, approval: 'jeton-clic' }),
    });
    await ready(b);
    const { turnId } = (await b.call('agent.ask', { text: 'jette vieux.txt', trigger: 'text' })).result;
    await until(finished(b, turnId), 'fin du tour');
    expect(b.coreCalls.find((c) => c.method === 'system.trash')).toEqual({ method: 'system.trash', params: { path, approval: 'jeton-clic' } });
    const ok = ofTurn(b, turnId).find((e) => e.kind === 'tool' && e.status === 'ok') as Extract<AgentEventMessage, { kind: 'tool' }>;
    expect(ok.undoable).toBe(true);
    expect((await b.call('agent.undo', { callId: ok.callId })).result).toEqual({ ok: true });
    expect(b.coreCalls.at(-1)).toEqual({
      method: 'system.move',
      params: { from: '/corbeille/vieux.txt', to: path, approval: 'jeton-annulation' },
    });
    expect((await b.call('agent.undo', { callId: ok.callId })).result).toEqual({ ok: false });
    expect((await b.call('agent.undo', { callId: 'inconnu' })).result).toEqual({ ok: false });
  });

  it('protected_action_without_core_token_is_refused', async () => {
    const home = join(tmp(), 'home');
    const path = `${home}/Documents/vieux.txt`;
    const cloud = new FakeModel([callTools({ name: 'files_trash', args: { path } }), say('Rien fait.')]);
    const b = brain({
      home,
      cloud: { [DEEPSEEK]: cloud },
      // Approbation sans jeton du cœur : jamais exécutée.
      onConfirm: (ev, br) => void br.call('agent.confirm', { requestId: ev.requestId, approved: true }),
    });
    await ready(b);
    const { turnId } = (await b.call('agent.ask', { text: 'jette vieux.txt', trigger: 'text' })).result;
    await until(finished(b, turnId), 'fin du tour');
    expect(b.coreCalls.some((c) => c.method === 'system.trash')).toBe(false);
    expect(ofTurn(b, turnId).find((e) => e.kind === 'tool')).toMatchObject({ tool: 'files_trash', status: 'refused' });
  });

  it('models_status_catalog_and_usage', async () => {
    const b = brain({ cloud: { [DEEPSEEK]: new FakeModel([say('Bonjour.')]) } });
    await ready(b);
    const status = (await b.call('models.status')).result;
    expect(status.local).toMatchObject({ tier: 'cpu-s', detectedTier: 'cpu-s', residency: 'resident', state: 'absent', modelId: null });
    expect(status.roles.general).toMatchObject({
      configured: true,
      provider: 'deepseek',
      model: ECO.general!.model,
      keyPresent: true,
      online: true,
      effectiveRole: 'general',
    });
    // Clé DashScope absente : rôle configuré mais inutilisable, sans repli image.
    expect(status.roles.vision).toMatchObject({ configured: true, provider: 'dashscope', keyPresent: false, effectiveRole: null });
    expect(status.preset).toBeNull();

    const catalog = (await b.call('models.catalog')).result;
    expect(catalog.entries.some((e: { id: string }) => e.id === ECO.general!.model)).toBe(true);
    expect(catalog.presets.economique).toEqual(ECO);
    expect(catalog.presets.local).toEqual({ general: null, complex: null, vision: null });

    const { turnId } = (await b.call('agent.ask', { text: 'salut', trigger: 'text' })).result;
    await until(finished(b, turnId), 'fin du tour');
    const usage = (await b.call('usage.summary', { days: 7 })).result;
    expect(usage.rows).toEqual([expect.objectContaining({ provider: 'deepseek', inputTokens: 10, outputTokens: 5 })]);
  });

  it('no_model_error_without_roles', async () => {
    const b = brain();
    expect((await b.init(join(tmp(), 'ifa.db'))).result).toEqual({ ok: true });
    const { turnId } = (await b.call('agent.ask', { text: 'salut', trigger: 'text' })).result;
    await until(finished(b, turnId), 'fin du tour');
    expect(ofTurn(b, turnId).at(-1)).toMatchObject({ kind: 'error', code: 'no_model' });
  });

  it('local_model_built_per_tier_and_loaded_at_startup', async () => {
    const built: { opts: any; model: FakeModel & { loads: number; unloads: number } }[] = [];
    const b = brain({
      createLocal: (o) => {
        const model = Object.assign(new FakeModel([say('Réponse locale.')], { kind: 'local', modelId: o.model.id }), {
          loads: 0,
          unloads: 0,
        });
        Object.assign(model, {
          load: async () => void model.loads++,
          unload: async () => void model.unloads++,
        });
        built.push({ opts: o, model });
        return model;
      },
    });
    const modelsDir = join(tmp(), 'models');
    expect((await b.call('brain.init', { dbPath: join(tmp(), 'ifa.db'), dbKeyHex: KEY_A, hardware: HARDWARE, modelsDir })).result).toEqual({
      ok: true,
    });
    await until(() => built.length === 1 && built[0]!.model.loads === 1, 'modèle local chargé');
    // 16 Go sur secteur : profil réactif, palier processeur, résident.
    expect(built[0]!.opts).toMatchObject({ tier: 'cpu-s', residency: 'resident', enabled: true, modelsDir });
    const status = (await b.call('models.status')).result;
    expect(status.local).toMatchObject({ tier: 'cpu-s', state: 'ready', modelId: built[0]!.opts.model.id });

    // Sans rôle en ligne : le modèle local répond.
    const { turnId } = (await b.call('agent.ask', { text: 'quelle heure ?', trigger: 'text' })).result;
    await until(finished(b, turnId), 'fin du tour');
    expect(ofTurn(b, turnId).find((e) => e.kind === 'route')).toMatchObject({ role: 'local_simple', reason: 'no_cloud' });
    expect(ofTurn(b, turnId).at(-1)).toMatchObject({ kind: 'done', text: 'Réponse locale.' });

    // Un réglage du modèle local le reconstruit (l'ancien est déchargé), sans redémarrer le cerveau.
    await b.call('settings.set', { key: 'models.local.enabled', value: false });
    await until(() => built.length === 2, 'modèle local reconstruit');
    expect(built[1]!.opts.enabled).toBe(false);
    await until(() => built[0]!.model.unloads === 1, 'ancien modèle déchargé');
    // Réglage sans effet sur le modèle : gardé tel quel.
    await b.call('settings.set', { key: 'models.local.suggested_tier', value: 'cpu-m' });
    for (let i = 0; i < 20; i++) await tick();
    expect(built).toHaveLength(2);
  });

  it('cancel_during_app_resolution_frees_the_next_turn', async () => {
    // Résolution d'application jamais rendue par le cœur (comme une invite Touch ID ouverte) :
    // l'annulation refuse tout de suite, le tour suivant n'attend pas.
    const cloud = new FakeModel([callTools({ name: 'apps_open', args: { name: 'Notes' } }), say('Ensuite.')]);
    const b = brain({ cloud: { [DEEPSEEK]: cloud }, core: { 'apps.resolve': () => new Promise(() => {}) } });
    await ready(b);
    const first = (await b.call('agent.ask', { text: 'ouvre Notes', trigger: 'text' })).result.turnId;
    await until(() => b.coreCalls.some((c) => c.method === 'apps.resolve'), 'résolution en cours');
    const second = (await b.call('agent.ask', { text: 'non, laisse', trigger: 'text' })).result.turnId;
    await until(finished(b, second), 'fin du second tour');
    expect(ofTurn(b, first).at(-1)).toMatchObject({ kind: 'error', code: 'cancelled' });
    expect(ofTurn(b, first).find((e) => e.kind === 'tool')).toMatchObject({ tool: 'apps_open', status: 'refused' });
    expect(b.events.some((e) => e.kind === 'confirm')).toBe(false);
    expect(b.coreCalls.some((c) => c.method === 'system.open')).toBe(false);
    expect(ofTurn(b, second).at(-1)).toMatchObject({ kind: 'done', text: 'Ensuite.' });
  });

  it('ask_after_close_is_refused', async () => {
    const b = brain();
    await ready(b);
    await b.ctx.agent!.close();
    const r = await b.call('agent.ask', { text: 'salut', trigger: 'text' });
    expect(r.error).toMatchObject({ code: -32603, message: 'Agent stopped' });
    expect(b.events).toEqual([]);
  });

  it('failed_service_build_leaves_brain_uninitialized', async () => {
    let failures = 1;
    const input = new PassThrough();
    const output = new PassThrough();
    const server = new RpcServer(input, output);
    const agentDeps = {
      get home() {
        if (failures-- > 0) throw new Error('construction impossible');
        return join(tmp(), 'home');
      },
    };
    const ctx = registerHandlers(server, '0.1.0', { agent: agentDeps });
    server.start();
    const replies: any[] = [];
    let buf = '';
    output.setEncoding('utf8');
    output.on('data', (d: string) => {
      buf += d;
      let i;
      while ((i = buf.indexOf('\n')) >= 0) {
        replies.push(JSON.parse(buf.slice(0, i)));
        buf = buf.slice(i + 1);
      }
    });
    const call = async (id: number, method: string, params?: object) => {
      input.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
      await until(() => replies.some((r) => r.id === id), method);
      return replies.find((r) => r.id === id);
    };
    const dbPath = join(tmp(), 'ifa.db');
    const stderr = vi.spyOn(process.stderr, 'write').mockImplementation(() => true);
    try {
      expect((await call(1, 'brain.init', { dbPath, dbKeyHex: KEY_A, hardware: HARDWARE })).error.code).toBe(-32603);
      expect(ctx.db).toBeNull();
      expect(ctx.agent).toBeNull();
      expect((await call(2, 'settings.get', { key: 'x' })).error.code).toBe(-32001);
      // Nouvel essai : réussit (la base n'est pas restée ouverte à moitié).
      expect((await call(3, 'brain.init', { dbPath, dbKeyHex: KEY_A, hardware: HARDWARE })).result).toEqual({ ok: true });
      expect(ctx.agent).not.toBeNull();
    } finally {
      stderr.mockRestore();
      ctx.daily?.close();
      await ctx.agent?.close();
      ctx.db?.close();
    }
  });
});

/** Faux modèle local suivi : chargements, retraits, état chargé. */
type TrackedLocal = FakeModel & { id: string; loads: number; retires: number; loaded: boolean };
function trackedLocal(id: string, script: FakeStep[], state: 'ready' | 'absent' = 'ready'): TrackedLocal {
  const m = Object.assign(new FakeModel(script, { kind: 'local', modelId: id, state }), { id, loads: 0, retires: 0, loaded: false });
  Object.assign(m, {
    load: async () => {
      m.loads++;
      m.loaded = true;
    },
    unload: async () => {
      m.loaded = false;
    },
    retire: async () => {
      m.retires++;
      m.loaded = false;
    },
  });
  return m;
}

/** GGUF recommandé « installé » : fichier creux de la taille attendue. */
function installRecommended(modelsDir: string, id: string): void {
  const entry = LOCAL_MODELS.find((m) => m.id === id)!;
  mkdirSync(join(modelsDir, 'llm'), { recursive: true });
  const fd = openSync(join(modelsDir, 'llm', entry.file), 'w');
  ftruncateSync(fd, entry.sizeBytes!);
  closeSync(fd);
}

describe('agent RPC, modèle local remplacé', () => {
  const SMALL = 'qwen3-1.7b-q4km';
  const MEDIUM = 'qwen3-4b-instruct-2507-q4km';

  async function localBrain(scripts: Record<string, FakeStep[][]>, states: Record<string, 'ready' | 'absent'> = {}) {
    let release!: () => void;
    const held = new Promise<void>((r) => (release = r));
    const built: TrackedLocal[] = [];
    const b = brain({
      core: { 'system.search': () => held.then(() => ({ items: [] })) },
      createLocal: (o) => {
        const m = trackedLocal(o.model.id, scripts[o.model.id]?.shift() ?? [], states[o.model.id] ?? 'ready');
        built.push(m);
        return m;
      },
    });
    const modelsDir = join(tmp(), 'models');
    installRecommended(modelsDir, MEDIUM);
    expect((await b.call('brain.init', { dbPath: join(tmp(), 'ifa.db'), dbKeyHex: KEY_A, hardware: HARDWARE, modelsDir })).result).toEqual({
      ok: true,
    });
    await until(() => built.length === 1, 'modèle local construit');
    return { b, built, release };
  }

  it('replaced_local_model_is_retired_mid_turn', async () => {
    const { b, built, release } = await localBrain({
      [SMALL]: [[callTools({ name: 'files_search', args: { query: 'rapport' } })]],
      [MEDIUM]: [[say('Rien trouvé.')]],
    });
    await until(() => built[0]!.loads === 1, 'modèle résident chargé');
    const { turnId } = (await b.call('agent.ask', { text: 'cherche le rapport', trigger: 'text' })).result;
    await until(() => b.coreCalls.some((c) => c.method === 'system.search'), 'outil en cours');
    // Changement de modèle pendant que le tour attend son outil.
    await b.call('settings.set', { key: 'models.local.model', value: MEDIUM });
    await until(() => built.length === 2 && built[0]!.retires === 1, 'ancien modèle retiré');
    release();
    await until(finished(b, turnId), 'fin du tour');
    expect(ofTurn(b, turnId).at(-1)).toMatchObject({ kind: 'done', text: 'Rien trouvé.' });
    const [old, current] = built as [TrackedLocal, TrackedLocal];
    // Le second appel du tour est allé au nouveau modèle ; l'ancien n'est jamais rechargé.
    expect(old.calls).toBe(1);
    expect(current.calls).toBe(1);
    expect(old.loads).toBe(1);
    expect(old.loaded).toBe(false);
    expect(current.id).toBe(MEDIUM);
  });

  it('replaced_role_model_is_retired_mid_turn', async () => {
    // `general` tenu par un modèle de la bibliothèque ; `local_simple` absent.
    const { b, built, release } = await localBrain(
      { [MEDIUM]: [[callTools({ name: 'files_search', args: { query: 'rapport' } })], [say('Rien.')]] },
      { [SMALL]: 'absent' },
    );
    await b.call('settings.set', { key: 'models.roles', value: { general: { provider: 'local', model: MEDIUM }, complex: null, vision: null } });
    const { turnId } = (await b.call('agent.ask', { text: 'cherche le rapport', trigger: 'text' })).result;
    await until(() => b.coreCalls.some((c) => c.method === 'system.search'), 'outil en cours');
    const role = built.find((m) => m.id === MEDIUM)!;
    expect(role.calls).toBe(1);
    // Profil changé : modèles reconstruits, l'instance du rôle est retirée.
    await b.call('settings.set', { key: 'resources.profile', value: 'ultralight' });
    await until(() => role.retires === 1, 'instance du rôle retirée');
    release();
    await until(finished(b, turnId), 'fin du tour');
    expect(ofTurn(b, turnId).at(-1)).toMatchObject({ kind: 'done', text: 'Rien.' });
    const roles = built.filter((m) => m.id === MEDIUM);
    expect(roles).toHaveLength(2);
    expect(roles[0]!.calls).toBe(1);
    expect(roles[1]!.calls).toBe(1);
    expect(roles[0]!.loads).toBe(0);
  });
});

describe('agent RPC, screen reads', () => {
  it('owner_computer_use_not_stale_after_a_pending_recap_read', async () => {
    const DESKTOP = { app: { bundleId: 'com.apple.finder', name: 'Finder' }, nodes: [{ label: 'Bureau', role: 'AXGroup' }] };
    const INBOX = {
      url: 'https://mail.google.com/mail/u/0/#inbox',
      title: 'Boîte de réception - Gmail',
      nodes: [
        { id: 1, role: 'AXRow', label: '', frame: { x: 0, y: 100, w: 1200, h: 40 } },
        { id: 2, role: 'AXStaticText', label: 'Koffi', pressable: false, frame: { x: 100, y: 112, w: 150, h: 16 } },
        { id: 3, role: 'AXStaticText', label: 'Facture', pressable: false, frame: { x: 350, y: 112, w: 150, h: 16 } },
        { id: 4, role: 'AXStaticText', label: '10:42', pressable: false, frame: { x: 600, y: 112, w: 150, h: 16 } },
      ],
    };
    const screen = fakeScreenCore({
      screens: { desktop: DESKTOP, opened: INBOX } as never,
      start: 'desktop',
      next: (_s, a) => (a.kind === 'open_url' ? 'opened' : undefined),
    });
    // Like the core's turn tracker: the newest turn seen in the events is current, older ones are stale.
    const stale: string[] = [];
    const current = () => {
      const seen: string[] = [];
      for (const e of b.events) if (e.turnId && !seen.includes(e.turnId)) seen.push(e.turnId);
      return seen.at(-1);
    };
    const forward = (method: string) => (p: Record<string, unknown>) => {
      if (method === 'screen.session.start' && p.turnId !== current()) stale.push(String(p.turnId));
      return screen.request(method as never, p as never);
    };
    let recap: Promise<unknown> | null = null;
    const general = new FakeModel([
      () => {
        // The recap fires while the owner's turn runs.
        recap = b.ctx.agent!.screenReader.read('gmail', Date.parse('2026-10-20T00:00:00Z'), new AbortController().signal);
        return callTools({ name: 'computer_use', args: { goal: 'regarder le bureau' } });
      },
      say('C’est fait.'),
    ]);
    const vision = new FakeModel([step({ kind: 'done', summary: 'fait' })]);
    const b = brain({
      cloud: { [DEEPSEEK]: general, 'ollama/qwen-vl': vision },
      core: Object.fromEntries(
        ['screen.permissions', 'screen.session.start', 'screen.session.end', 'screen.observe', 'screen.open_url', 'screen.classify', 'screen.act'].map((m) => [m, forward(m)]),
      ),
    });
    const ollamaVision = { provider: 'ollama', model: 'qwen-vl' };
    await ready(b, { ...ECO, vision: ollamaVision } as typeof ECO);
    expect((await b.call('settings.set', { key: 'models.custom', value: [{ ...ollamaVision, tools: true, vision: true }] })).result).toEqual({ ok: true });
    const { turnId } = (await b.call('agent.ask', { text: 'regarde mon bureau', trigger: 'text' })).result;
    await until(finished(b, turnId), 'fin du tour');
    expect(ofTurn(b, turnId).map(label)).toContain('tool computer_use ok');
    // The recap read waited for the owner's turn, then ran in its own turn.
    await expect(recap!).resolves.toHaveLength(1);
    const starts = screen.calls.filter((c) => c.method === 'screen.session.start').map((c) => String(c.params.turnId));
    expect(starts[0]).toBe(turnId);
    expect(starts[1]).toMatch(/^read-/);
    expect(stale).toEqual([]);
  });
});
