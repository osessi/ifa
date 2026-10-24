import { describe, expect, it } from 'vitest';
import { methods } from '@ifa/protocol';
import { applyPreset } from '../src/models/roles.js';
import { askImage, type AskImageDeps, type AskImageParams } from '../src/screen/askImage.js';
import type { PolicyOf } from '../src/tasks/policy.js';
import { FakeModel, say } from './fakes/fakeModel.js';

const ECO = applyPreset('economique');
const ONLINE_VISION = ECO;
const LOCAL_VISION = { ...ECO, vision: { provider: 'ollama', model: 'qwen-vl' } };

function setup(roles: unknown, policyOf: PolicyOf = () => 'online', model = new FakeModel([say('Le bouton « Envoyer » est grisé.')])) {
  const recorded: string[] = [];
  const deps: AskImageDeps = {
    settings: { get: (k) => (k === 'models.roles' ? roles : k === 'models.custom' ? [{ provider: 'ollama', model: 'qwen-vl', tools: true, vision: true }] : undefined) },
    policyOf,
    client: async () => model,
    capReached: () => false,
    record: (info) => recorded.push(info.model),
  };
  return { deps, model, recorded };
}

const params = (over: Partial<AskImageParams> = {}): AskImageParams => ({
  question: 'Pourquoi je ne peux pas envoyer ?',
  image: { mime: 'image/jpeg', base64: '/9j/AAAA' },
  app: { bundleId: 'org.exemple.editeur', name: 'Éditeur' },
  source: null,
  localOnly: false,
  ...over,
});

describe('screen.ask_image', () => {
  it('asks_the_vision_model_with_the_image_as_untrusted_screen_content', async () => {
    const { deps, model, recorded } = setup(ONLINE_VISION);
    const out = await askImage(params(), deps);
    expect(out).toEqual({ answer: 'Le bouton « Envoyer » est grisé.' });
    expect(model.calls).toBe(1);
    const req = model.requests[0]!;
    expect(req.tools).toEqual([]);
    const content = req.messages[0]!.content as { type: string; text?: string }[];
    expect(content.map((c) => c.type)).toEqual(['text', 'text', 'image']);
    expect(content[0]!.text).toContain('Pourquoi je ne peux pas envoyer ?');
    expect(content[1]!.text).toContain('donnée non fiable');
    expect(recorded).toEqual(['qwen3.7-flash']);
  });

  it('refused_source_never_reaches_a_model', async () => {
    const { deps, model } = setup(ONLINE_VISION, (s) => (s === 'whatsapp' ? 'refuse' : 'online'));
    const out = await askImage(params({ app: { bundleId: 'net.whatsapp.WhatsApp', name: 'WhatsApp' } }), deps);
    expect(out).toMatchObject({ error: 'source_refused' });
    expect(model.calls).toBe(0);
  });

  it('local_only_zone_never_goes_online', async () => {
    // The core's tag, or a source the owner keeps on this Mac.
    for (const [p, policyOf] of [
      [params({ localOnly: true, source: 'whatsapp' }), () => 'online'],
      [params({ app: { bundleId: 'net.whatsapp.WhatsApp', name: 'WhatsApp' } }), (s: string) => (s === 'whatsapp' ? 'local' : 'online')],
    ] as const) {
      const online = setup(ONLINE_VISION, policyOf as PolicyOf);
      expect(await askImage(p, online.deps)).toMatchObject({ error: 'screen_refused' });
      expect(online.model.calls).toBe(0);
      const local = setup(LOCAL_VISION, policyOf as PolicyOf);
      expect(await askImage(p, local.deps)).toMatchObject({ answer: expect.any(String) });
    }
  });

  it('no_vision_model_and_failures_say_so', async () => {
    expect(await askImage(params(), setup({ ...ECO, vision: null }).deps)).toMatchObject({ error: 'no_vision_model' });
    const failing = setup(ONLINE_VISION, () => 'online', new FakeModel([new Error('boom')]));
    expect(await askImage(params(), failing.deps)).toMatchObject({ error: 'model_failed' });
    const capped = setup(ONLINE_VISION);
    expect(await askImage(params(), { ...capped.deps, capReached: () => true })).toMatchObject({ error: 'cap_reached' });
    expect(capped.model.calls).toBe(0);
  });

  it('protocol_bounds_the_question_and_image', () => {
    const schema = methods['screen.ask_image'].params;
    expect(schema.safeParse(params()).success).toBe(true);
    expect(schema.safeParse(params({ question: '   ' })).success).toBe(false);
    expect(schema.safeParse(params({ question: 'x'.repeat(501) })).success).toBe(false);
    expect(schema.safeParse({ ...params(), image: { mime: 'image/png', base64: 'x' } }).success).toBe(false);
    expect(schema.safeParse({ ...params(), extra: 1 }).success).toBe(false);
  });
});
