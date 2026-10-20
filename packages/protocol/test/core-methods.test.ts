import { describe, expect, it } from 'vitest';
import { coreMethods, methods, agentEventSchema } from '../src/index';

describe('core methods', () => {
  it('core_methods_reject_bad_params', () => {
    expect(coreMethods['system.volume'].params.safeParse({ action: 'set', level: 150 }).success).toBe(false);
    expect(coreMethods['system.volume'].params.safeParse({ action: 'set', level: 40 }).success).toBe(true);
    expect(coreMethods['system.search'].params.safeParse({ kind: 'any', limit: 5 }).success).toBe(false);
    expect(methods['agent.ask'].params.safeParse({ text: '', trigger: 'text' }).success).toBe(false);
    expect(methods['agent.ask'].params.safeParse({ text: 'salut', trigger: 'voice' }).success).toBe(true);
  });

  it('brain_init_hardware_and_models_dir_are_optional', () => {
    const p = methods['brain.init'].params;
    expect(p.safeParse({ dbPath: 'x', dbKeyHex: 'a'.repeat(64) }).success).toBe(true);
    expect(p.safeParse({ dbPath: 'x', dbKeyHex: 'a'.repeat(64), modelsDir: '/m' }).success).toBe(true);
  });

  it('system_open_result_may_say_revealed', () => {
    const r = coreMethods['system.open'].result;
    expect(r.safeParse({ ok: true }).success).toBe(true);
    expect(r.safeParse({ ok: true, revealed: true }).success).toBe(true);
    expect(r.safeParse({ ok: true, revealed: 'oui' }).success).toBe(false);
  });

  it('biometric_takes_a_structured_action_and_may_return_a_token', () => {
    const p = coreMethods['auth.biometric'].params;
    expect(p.safeParse({ action: { tool: 'system.trash', params: { path: '/h/a.txt' } } }).success).toBe(true);
    expect(p.safeParse({ reason: 'texte libre' }).success).toBe(true);
    expect(p.safeParse({}).success).toBe(false);
    expect(
      p.safeParse({ reason: 'x', action: { tool: 'system.trash', params: { path: '/h/a.txt' } } }).success,
    ).toBe(false);
    const r = coreMethods['auth.biometric'].result;
    expect(r.safeParse({ ok: true, token: 'a'.repeat(64) }).success).toBe(true);
    expect(r.safeParse({ ok: false }).success).toBe(true);
  });

  it('trash_carries_an_optional_approval_token', () => {
    const p = coreMethods['system.trash'].params;
    expect(p.safeParse({ path: '/h/a.txt' }).success).toBe(true);
    expect(p.safeParse({ path: '/h/a.txt', approval: 'a'.repeat(64) }).success).toBe(true);
    expect(p.safeParse({ path: '/h/a.txt', approval: '' }).success).toBe(false);
  });

  it('agent_event_requires_known_kind', () => {
    expect(agentEventSchema.safeParse({ kind: 'text', delta: 'a' }).success).toBe(true);
    expect(agentEventSchema.safeParse({ kind: 'nope' }).success).toBe(false);
  });
});
