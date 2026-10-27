import { afterEach, describe, expect, it } from 'vitest';
import { route, RouteError, ModelClients, type RouteEnv } from '../src/agent/router.js';
import { CATALOG, PRESETS } from '../src/models/catalog.js';
import { applyPreset, DEFAULT_ROLES } from '../src/models/roles.js';
import type { RolesConfig } from '../src/models/types.js';
import { FakeModel, say } from './fakes/fakeModel.js';
import { agentHarness, type Harness } from './fakes/agentHarness.js';
import { useTempDir } from './helpers.js';

const tmp = useTempDir();
const opened: Harness[] = [];
const harness = (opts: Omit<Parameters<typeof agentHarness>[0], 'dir'>) => {
  const h = agentHarness({ dir: tmp(), ...opts });
  opened.push(h);
  return h;
};
afterEach(() => {
  for (const h of opened.splice(0)) h.db.close();
});

const localModel = () => new FakeModel([], { kind: 'local' });
const ECO = applyPreset('economique');
const catalogId = (id: string | undefined) => {
  const entry = CATALOG.find((e) => e.id === id);
  if (!entry) throw new Error('absent du catalogue');
  return entry;
};

function env(over: Partial<RouteEnv> = {}): RouteEnv {
  return {
    local: localModel(),
    roles: ECO,
    keyPresent: () => true,
    capReached: false,
    classify: async () => 'general',
    ...over,
  };
}

describe('route', () => {
  it('route_rules', async () => {
    const noLocal = { local: null };
    const none: RolesConfig = { ...DEFAULT_ROLES };
    const cases: [string, Parameters<typeof route>[0], RouteEnv, { role: string; reason: string }][] = [
      ['vision', { localOnly: false, needsVision: true }, env(), { role: 'vision', reason: 'vision' }],
      ['local_only', { localOnly: true, needsVision: false }, env(), { role: 'local_simple', reason: 'local_only' }],
      ['no_cloud', { localOnly: false, needsVision: false }, env({ roles: none }), { role: 'local_simple', reason: 'no_cloud' }],
      ['no_cloud (clés absentes)', { localOnly: false, needsVision: false }, env({ keyPresent: () => false }), { role: 'local_simple', reason: 'no_cloud' }],
      ['cap', { localOnly: false, needsVision: false }, env({ capReached: true }), { role: 'local_simple', reason: 'cap' }],
      ['no_local', { localOnly: false, needsVision: false }, env(noLocal), { role: 'general', reason: 'no_local' }],
      ['classified', { localOnly: false, needsVision: false }, env(), { role: 'general', reason: 'classified' }],
      [
        'classifier_failed',
        { localOnly: false, needsVision: false },
        env({ classify: () => Promise.reject(new Error('panne')) }),
        { role: 'general', reason: 'classifier_failed' },
      ],
      [
        'fallback',
        { localOnly: false, needsVision: false },
        env({ roles: { ...ECO, complex: null }, classify: async () => 'complex' }),
        { role: 'general', reason: 'fallback' },
      ],
    ];
    for (const [label, input, e, expected] of cases) {
      const r = await route(input, e);
      expect({ role: r.role, reason: r.reason }, label).toEqual(expected);
    }
  });

  it('local_only_never_picks_an_online_role', async () => {
    // Sans modèle local : seul un rôle servi hors ligne (Ollama sur la boucle locale) convient.
    const ollama: RolesConfig = { general: { provider: 'ollama', model: 'qwen3:4b' }, complex: ECO.complex, vision: null };
    const r = await route({ localOnly: true, needsVision: false }, env({ local: null, roles: ollama }));
    expect(r).toMatchObject({ role: 'general', reason: 'local_only', choice: { provider: 'ollama' } });
    await expect(route({ localOnly: true, needsVision: false }, env({ local: null }))).rejects.toMatchObject({
      code: 'no_model',
    });
  });

  it('local_absent_state_counts_as_no_local', async () => {
    const absent = new FakeModel([], { kind: 'local', state: 'absent' });
    const r = await route({ localOnly: false, needsVision: false }, env({ local: absent }));
    expect(r).toMatchObject({ role: 'general', reason: 'no_local' });
  });

  it('economique_routes_by_role', async () => {
    const preset = PRESETS.economique;
    const expectations: ['simple' | 'general' | 'complex', string, string | null][] = [
      ['simple', 'local_simple', null],
      ['general', 'general', catalogId(preset.general).id],
      ['complex', 'complex', catalogId(preset.complex).id],
    ];
    for (const [classified, role, model] of expectations) {
      const r = await route({ localOnly: false, needsVision: false }, env({ classify: async () => classified }));
      expect(r.role).toBe(role);
      expect(r.choice?.model ?? null).toBe(model);
      expect(r.reason).toBe('classified');
    }
    // Les libellés attendus du préréglage, lus dans le catalogue.
    expect(catalogId(preset.general).label).toBe('DeepSeek V4.1 Flash');
    expect(catalogId(preset.complex).label).toBe('DeepSeek V4.1 Flash');
  });

  it('complex_falls_back_to_general_then_local', async () => {
    const complexEmpty = await route(
      { localOnly: false, needsVision: false },
      env({ roles: { ...ECO, complex: null }, classify: async () => 'complex' }),
    );
    expect(complexEmpty).toMatchObject({ role: 'general', reason: 'fallback', choice: ECO.general });

    // `general` sans clé (DeepSeek absent) : `complex` vide → `general` → `local_simple`.
    const deepseekGeneral: RolesConfig = { general: ECO.general, complex: null, vision: ECO.vision };
    const noKey = await route(
      { localOnly: false, needsVision: false },
      env({ roles: deepseekGeneral, keyPresent: (p) => p !== 'deepseek', classify: async () => 'complex' }),
    );
    expect(noKey).toMatchObject({ role: 'local_simple', choice: null });
  });

  it('vision_needs_a_vision_listed_model', async () => {
    // deepseek-flash is a text model for Ifa: never chosen for an image.
    const flash = { ...ECO, vision: ECO.general };
    await expect(route({ localOnly: false, needsVision: true }, env({ roles: flash }))).rejects.toMatchObject({ code: 'no_vision_model' });
    // Same rule as visionReady: its key must be present too.
    await expect(route({ localOnly: false, needsVision: true }, env({ keyPresent: () => false }))).rejects.toMatchObject({
      code: 'no_vision_model',
    });
    await expect(route({ localOnly: false, needsVision: true }, env())).resolves.toMatchObject({ role: 'vision', choice: ECO.vision });
  });

  it('vision_without_model_errors', async () => {
    let classified = 0;
    const e = env({
      roles: { ...ECO, vision: null },
      classify: async () => {
        classified++;
        return 'general';
      },
    });
    await expect(route({ localOnly: false, needsVision: true }, e)).rejects.toMatchObject({
      name: 'RouteError',
      code: 'no_vision_model',
      message: 'Aucun modèle de vision n’est configuré.',
    });
    expect(classified).toBe(0);

    // Bout en bout : aucun modèle appelé, jamais de repli vers un modèle texte.
    const cloud = new FakeModel([say('non')]);
    const local = localModel();
    const h = harness({
      settings: { 'models.roles': { ...ECO, vision: null } },
      keys: { deepseek: 'cle-test', dashscope: 'cle-test' },
      cloud: { [`deepseek/${ECO.general!.model}`]: cloud },
      local,
      classify: 'general',
    });
    const res = await h.run('que vois-tu sur cette image ?', { needsVision: true });
    expect(res.status).toBe('error');
    expect(h.events.find((ev) => ev.kind === 'error')).toMatchObject({ code: 'no_vision_model' });
    expect(cloud.calls + local.calls).toBe(0);
  });

  it('no_model_fails_fast', async () => {
    await expect(route({ localOnly: false, needsVision: false }, env({ local: null, roles: { ...DEFAULT_ROLES } }))).rejects.toBeInstanceOf(
      RouteError,
    );
    const h = harness({});
    const started = performance.now();
    const res = await h.run('ouvre Factures');
    expect(performance.now() - started).toBeLessThan(1_000);
    expect(res.status).toBe('error');
    expect(h.events.find((ev) => ev.kind === 'error')).toMatchObject({ code: 'no_model' });
  });

  it('fully_local_never_calls_cloud', async () => {
    const local = new FakeModel([say('Il est 10 h.')], { kind: 'local' });
    const h = harness({ settings: { 'models.preset': 'local', 'models.roles': applyPreset('local') }, local, classify: 'general' });
    const res = await h.run('quelle heure est-il ?');
    expect(res).toMatchObject({ status: 'done', text: 'Il est 10 h.' });
    expect(h.created).toEqual([]);
    expect(h.keyRequests).toEqual([]);
    expect(h.coreCalls.filter((c) => c.method === 'secrets.get')).toEqual([]);
    expect(h.events.find((ev) => ev.kind === 'route')).toMatchObject({ role: 'local_simple', online: false, reason: 'no_cloud' });
  });
});

describe('ModelClients', () => {
  it('cached_per_model_rebuilt_on_key_or_roles_change', async () => {
    let key = 'cle-1';
    const roles: { value: unknown } = { value: ECO };
    const built: string[] = [];
    const clients = new ModelClients({
      keys: {
        entry: async () => ({ value: key, origin: null }),
        getCustom: async () => ({ value: null, origin: null }),
      },
      settings: { get: (k) => (k === 'models.roles' ? roles.value : null) },
      create: (cfg) => {
        built.push(`${cfg.provider}/${cfg.modelId}`);
        return new FakeModel([], { provider: cfg.provider, modelId: cfg.modelId });
      },
    });
    const info = { provider: 'deepseek', model: ECO.general!.model, label: 'x', tools: true, vision: false, priceInPerM: null, priceOutPerM: null, source: 'catalog' } as const;
    const a = await clients.get(info);
    expect(await clients.get(info)).toBe(a);
    key = 'cle-2'; // `secrets.changed` a vidé le cache du SecretStore : nouvelle clé lue.
    const b = await clients.get(info);
    expect(b).not.toBe(a);
    roles.value = { ...ECO, complex: null }; // `models.roles` changé.
    const c = await clients.get(info);
    expect(c).not.toBe(b);
    expect(built).toHaveLength(3);
  });
});
