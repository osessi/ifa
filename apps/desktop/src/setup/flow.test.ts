import { describe, expect, it } from 'vitest';
import type { LocalLibraryEntry } from '@ifa/protocol';
import { parseCatalog } from '../agent/modelSettingsLogic';
import type { LibraryInfo } from '../agent/LocalLibrary';
import { canSkip, duFilled, ESSENTIAL, nextStep, permissionCards, prevStep, readVoiceSkipped, resumeStep, SETUP_STEPS, skipStep, VOICE_SKIPPED_KEY, type SetupCtx, type SetupStep } from './flow';
import { customRoles, MODEL_NAME_MAX, recommendedDownloads, requiredProviders } from './requirements';

const ready: SetupCtx = {
  voiceSkipped: false,
  enrolled: true,
  voicePackReady: true,
  preset: 'economique',
  permissions: { microphone: 'granted', accessibility: 'denied', screenRecording: 'denied' },
};

function walk(ctx: SetupCtx): SetupStep[] {
  const path: SetupStep[] = ['welcome'];
  while (path[path.length - 1] !== 'done' && path.length < 20) path.push(nextStep(path[path.length - 1], ctx));
  return path;
}

describe('setup flow', () => {
  it('linear_path_complete', () => {
    expect(walk(ready)).toEqual(['welcome', 'name', 'look', 'states', 'models', 'speech', 'voice', 'triggers', 'permissions', 'wake', 'done']);
    expect(nextStep('done', ready)).toBe('done');
    expect(prevStep('wake', ready)).toBe('permissions');
    expect(prevStep('states', ready)).toBe('look');
    expect(prevStep('name', ready)).toBe('welcome');
    expect(prevStep('welcome', ready)).toBe('welcome');
  });

  it('voice_skipped_skips_wake_and_mic_card', () => {
    const skipped = { ...ready, voiceSkipped: true, enrolled: false, voicePackReady: false };
    expect(walk(skipped)).toEqual(['welcome', 'name', 'look', 'states', 'models', 'speech', 'voice', 'triggers', 'permissions', 'done']);
    expect(prevStep('done', skipped)).toBe('permissions');
    expect(permissionCards(skipped)).toEqual(['accessibility', 'screenRecording']);
    expect(permissionCards(ready)).toEqual(['microphone', 'accessibility', 'screenRecording']);
    // Not enrolled (voice not skipped) also skips the wake test.
    expect(nextStep('permissions', { ...ready, enrolled: false })).toBe('done');
    expect(prevStep('done', ready)).toBe('wake');
  });

  it('unsupported permissions get no card', () => {
    const ctx: SetupCtx = { ...ready, permissions: { microphone: 'granted', accessibility: 'unsupported', screenRecording: 'unsupported' } };
    expect(permissionCards(ctx)).toEqual(['microphone']);
  });

  it('screen_control_permissions_are_essential', () => {
    expect(ESSENTIAL).toEqual(['accessibility', 'screenRecording']);
  });

  it('voice waits on the voice pack unless skipped', () => {
    expect(nextStep('voice', { ...ready, voicePackReady: false })).toBe('voice');
    expect(nextStep('voice', { ...ready, voicePackReady: false, voiceSkipped: true })).toBe('triggers');
  });

  it('models_requires_preset_or_later', () => {
    expect(nextStep('models', { ...ready, preset: null })).toBe('models');
    expect(skipStep('models', { ...ready, preset: null })).toBe('speech');
    expect(nextStep('models', { ...ready, preset: 'custom' })).toBe('speech');
    expect(nextStep('models', { ...ready, preset: 'local' })).toBe('speech');
  });

  it('later_on_every_screen_but_the_first_and_last', () => {
    expect(SETUP_STEPS.filter((s) => !canSkip(s))).toEqual(['welcome', 'done']);
    // « Plus tard » passes what « Continuer » waits for.
    expect(skipStep('voice', { ...ready, voicePackReady: false })).toBe('triggers');
    expect(skipStep('done', ready)).toBe('done');
  });

  it('resume_after_relaunch', () => {
    expect(resumeStep('permissions', ready)).toBe('permissions');
    expect(resumeStep('done', ready)).toBe('done');
    expect(resumeStep('done', { ...ready, preset: null, voicePackReady: false })).toBe('done');
    for (const garbage of [null, undefined, 42, '', 'Permissions', 'toString', 'hasOwnProperty', { step: 'voice' }, ['voice']]) {
      expect(resumeStep(garbage, ready)).toBe('welcome');
    }
    // A models step left with « Plus tard » is not shown again.
    expect(resumeStep('permissions', { ...ready, preset: null })).toBe('permissions');
    // The voice still waiting on its pack (no « Plus tard ») is where the assistant resumes.
    expect(resumeStep('permissions', { ...ready, voicePackReady: false })).toBe('voice');
    expect(resumeStep('wake', { ...ready, voiceSkipped: true })).toBe('done');
  });

  it('resume_from_an_older_assistant', () => {
    // The privacy screen became the welcome's lines: its saved step resumes at the next screen.
    expect(resumeStep('privacy', ready)).toBe('states');
  });

  it('resume_after_voice_skipped', () => {
    // After the Screen Recording relaunch: no pack, no voiceprint, the skip restored from settings.
    const relaunched: SetupCtx = { ...ready, enrolled: false, voicePackReady: false, voiceSkipped: readVoiceSkipped(true) };
    expect(VOICE_SKIPPED_KEY).toBe('setup.voice_skipped');
    expect(resumeStep('permissions', relaunched)).toBe('permissions');
    expect(permissionCards(relaunched)).toEqual(['accessibility', 'screenRecording']);
    for (const v of [null, undefined, 'true', 1, {}]) expect(readVoiceSkipped(v)).toBe(false);
  });

  it('du_marks_fill_with_the_progress', () => {
    expect(duFilled(0, 11)).toBe(0);
    expect(duFilled(5, 11)).toBe(4);
    expect(duFilled(10, 11)).toBe(8);
    expect(duFilled(0, 1)).toBe(8);
  });
});

const catalog = parseCatalog({
  entries: [],
  presets: {
    economique: {
      general: { provider: 'deepseek', model: 'ds-a' },
      complex: { provider: 'deepseek', model: 'ds-b' },
      vision: { provider: 'dashscope', model: 'qw-a' },
    },
    premium: { general: { provider: 'anthropic', model: 'an-a' }, complex: { provider: 'anthropic', model: 'an-a' }, vision: null },
    local: { general: null, complex: null, vision: null },
  },
});

describe('setup requirements', () => {
  it('required_providers_from_catalog', () => {
    expect(requiredProviders(catalog, 'economique')).toEqual(['deepseek', 'dashscope']);
    expect(requiredProviders(catalog, 'premium')).toEqual(['anthropic']);
    expect(requiredProviders(catalog, 'local')).toEqual([]);
    // Preset missing from the brain's catalog: nothing invented.
    expect(requiredProviders(catalog, 'premium_openai')).toEqual([]);
  });

  it('custom_model_typed_freely', () => {
    const choice = { provider: 'openrouter', model: 'vendor/model-2031' };
    expect(customRoles('openrouter', '  vendor/model-2031 ', null)).toEqual({ general: choice, complex: choice, vision: null });
    // The image role already chosen stays: screen control keeps its eyes.
    const vision = { provider: 'dashscope', model: 'qw-a' };
    expect(customRoles('openrouter', 'vendor/model-2031', vision)?.vision).toEqual(vision);
    expect(customRoles('openrouter', '   ', vision)).toBeNull();
    expect(customRoles('openai', 'm'.repeat(MODEL_NAME_MAX), null)?.general?.model).toHaveLength(MODEL_NAME_MAX);
    expect(customRoles('openai', 'm'.repeat(MODEL_NAME_MAX + 1), null)).toBeNull();
  });

  const entry = (id: string, over: Partial<LocalLibraryEntry> = {}): LocalLibraryEntry => ({
    id,
    label: id,
    repo: 'org/repo',
    revision: 'main',
    file: `${id}.gguf`,
    sizeBytes: 1,
    sha256: null,
    license: null,
    source: 'recommended',
    tiers: [],
    recommended: false,
    fits: true,
    installed: false,
    verified: false,
    download: null,
    ...over,
  });
  const lib: LibraryInfo = {
    tier: 'cpu-m',
    detectedTier: 'cpu-m',
    freeBytes: null,
    models: [
      entry('llm-small'),
      entry('llm-medium', { recommended: true }),
      entry('emb-a', { group: 'embedding' }),
      entry('emb-b', { group: 'embedding', recommended: true }),
      entry('custom-x', { source: 'custom', recommended: true }),
    ],
  };

  it('recommended_downloads_by_preset', () => {
    expect(recommendedDownloads(lib, 'local', false)).toEqual([
      { id: 'llm-medium', required: true },
      { id: 'voice_pack', required: false },
      { id: 'emb-b', required: false },
    ]);
    expect(recommendedDownloads(lib, 'economique', true)).toEqual([
      { id: 'llm-medium', required: false },
      { id: 'emb-b', required: false },
    ]);
    const installed = { ...lib, models: lib.models.map((m) => ({ ...m, installed: true })) };
    expect(recommendedDownloads(installed, 'economique', false)).toEqual([{ id: 'voice_pack', required: false }]);
  });
});
