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

  it('folders_granted_lists_at_most_eight_folders', () => {
    const m = coreMethods['folders.granted'];
    expect(m.params.safeParse({}).success).toBe(true);
    expect(m.result.safeParse({ folders: ['/Users/awa/Documents'] }).success).toBe(true);
    expect(m.result.safeParse({ folders: Array(9).fill('/a') }).success).toBe(false);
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

  it('biometric_takes_only_a_structured_action_and_may_return_a_token', () => {
    const p = coreMethods['auth.biometric'].params;
    expect(p.safeParse({ action: { tool: 'system.trash', params: { path: '/h/a.txt' } } }).success).toBe(true);
    // Plus de texte libre : l'invite est toujours rédigée par le cœur.
    expect(p.safeParse({ reason: 'texte libre' }).success).toBe(false);
    expect(p.safeParse({}).success).toBe(false);
    const r = coreMethods['auth.biometric'].result;
    expect(r.safeParse({ ok: true, token: 'a'.repeat(64) }).success).toBe(true);
    expect(r.safeParse({ ok: false }).success).toBe(true);
  });

  it('trash_and_move_carry_an_optional_approval_token', () => {
    for (const [m, base] of [
      ['system.trash', { path: '/h/a.txt' }],
      ['system.move', { from: '/h/a.txt', to: '/h/b' }],
    ] as const) {
      const p = coreMethods[m].params;
      expect(p.safeParse(base).success).toBe(true);
      expect(p.safeParse({ ...base, approval: 'a'.repeat(64) }).success).toBe(true);
      expect(p.safeParse({ ...base, approval: '' }).success).toBe(false);
    }
    const r = coreMethods['system.trash'].result;
    expect(r.safeParse({ trashedPath: '/h/.Trash/a.txt', undoToken: 'b'.repeat(64) }).success).toBe(true);
    expect(r.safeParse({ trashedPath: '/h/.Trash/a.txt' }).success).toBe(true);
  });

  it('apps_resolve_returns_bundle_id_and_path', () => {
    expect(coreMethods['apps.resolve'].params.safeParse({ name: 'Notes' }).success).toBe(true);
    expect(coreMethods['apps.resolve'].params.safeParse({ name: '' }).success).toBe(false);
    expect(
      coreMethods['apps.resolve'].result.safeParse({ bundleId: 'com.apple.Notes', path: '/System/Applications/Notes.app' })
        .success,
    ).toBe(true);
  });

  it('confirm_event_may_carry_an_action_and_answer_an_approval', () => {
    const ev = {
      kind: 'confirm',
      requestId: 'r',
      tool: 'files_trash',
      summary: 's',
      risk: 'local_write',
      untrusted: false,
      expiresAt: 1,
    };
    expect(agentEventSchema.safeParse(ev).success).toBe(true);
    expect(
      agentEventSchema.safeParse({ ...ev, action: { tool: 'system.trash', params: { path: '/h/a' } } }).success,
    ).toBe(true);
    const c = methods['agent.confirm'].params;
    expect(c.safeParse({ requestId: 'r', approved: true }).success).toBe(true);
    expect(c.safeParse({ requestId: 'r', approved: true, approval: 'a'.repeat(64) }).success).toBe(true);
  });

  it('agent_event_requires_known_kind', () => {
    expect(agentEventSchema.safeParse({ kind: 'text', delta: 'a' }).success).toBe(true);
    expect(agentEventSchema.safeParse({ kind: 'nope' }).success).toBe(false);
  });
});

describe('local models', () => {
  it('local_library_methods_are_additive_and_strict', async () => {
    const { localDownloadParamsSchema, modelsStatusSchema, TIER_IDS } = await import('../src/index');
    const p = methods['models.local.download'].params;
    expect(p.safeParse({ id: 'qwen' }).success).toBe(true);
    expect(p.safeParse({ repo: 'a/b', file: 'x.gguf' }).success).toBe(true);
    expect(p.safeParse({ url: 'https://huggingface.co/a/b/resolve/main/x.gguf' }).success).toBe(true);
    expect(localDownloadParamsSchema.safeParse({ id: 'x', url: 'y' }).success).toBe(false);
    expect(localDownloadParamsSchema.safeParse({}).success).toBe(false);
    expect(TIER_IDS).toContain('cpu-m');
    const slot = { configured: false, provider: null, model: null, keyPresent: false, online: false, effectiveRole: null };
    expect(
      modelsStatusSchema.safeParse({
        local: { tier: 'cpu-s', detectedTier: 'cpu-s', residency: 'resident', modelId: null, state: 'absent', reason: '', suggestedTier: null },
        roles: { general: slot, complex: slot, vision: slot },
        preset: null,
      }).success,
    ).toBe(true);
  });
});
