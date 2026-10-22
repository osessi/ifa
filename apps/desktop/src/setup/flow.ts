/** Setup assistant flow (pure): step order, gates, skips and resume after a relaunch. */
import type { PresetId } from '@ifa/protocol';

export const SETUP_STEPS = ['welcome', 'name', 'look', 'states', 'models', 'speech', 'voice', 'triggers', 'permissions', 'wake', 'done'] as const;
export type SetupStep = (typeof SETUP_STEPS)[number];

export type PermissionState = 'granted' | 'denied' | 'unsupported';
export type PermissionCard = 'microphone' | 'accessibility' | 'screenRecording';

export interface SetupCtx {
  voiceSkipped: boolean;
  enrolled: boolean;
  voicePackReady: boolean;
  preset: PresetId | 'custom' | null;
  permissions: Record<PermissionCard, PermissionState>;
}

/** Setting that keeps « Plus tard » on the voice step across a relaunch (`setup_set`). */
export const VOICE_SKIPPED_KEY = 'setup.voice_skipped';

/** `SetupCtx.voiceSkipped` from the saved setting: only `true` counts. */
export const readVoiceSkipped = (saved: unknown): boolean => saved === true;

/** Steps saved by an older assistant, and where they resume now. */
const RENAMED: Record<string, SetupStep> = { privacy: 'states' };

/** The wake test needs an enrolled voice. */
const showsWake = (ctx: SetupCtx): boolean => !ctx.voiceSkipped && ctx.enrolled;

/** Step left unvisited by the given context. */
const hidden = (step: SetupStep, ctx: SetupCtx): boolean => step === 'wake' && !showsWake(ctx);

/** The voice step shows the pack's progress; it is never passed silently (« Plus tard » is saved). */
const voiceWaits = (step: SetupStep, ctx: SetupCtx): boolean => step === 'voice' && !ctx.voiceSkipped && !ctx.voicePackReady;

/** « Continuer » cannot leave the current step yet (« Plus tard » can). */
function blocked(step: SetupStep, ctx: SetupCtx): boolean {
  return (step === 'models' && ctx.preset === null) || voiceWaits(step, ctx);
}

function move(step: SetupStep, ctx: SetupCtx, by: 1 | -1): SetupStep {
  let i = SETUP_STEPS.indexOf(step) + by;
  while (i > 0 && i < SETUP_STEPS.length - 1 && hidden(SETUP_STEPS[i], ctx)) i += by;
  return SETUP_STEPS[Math.min(Math.max(i, 0), SETUP_STEPS.length - 1)];
}

export function nextStep(step: SetupStep, ctx: SetupCtx): SetupStep {
  return blocked(step, ctx) ? step : move(step, ctx, 1);
}

/** « Plus tard »: the next step, whatever the current one still waits for. */
export function skipStep(step: SetupStep, ctx: SetupCtx): SetupStep {
  return move(step, ctx, 1);
}

export function prevStep(step: SetupStep, ctx: SetupCtx): SetupStep {
  return move(step, ctx, -1);
}

/** « Plus tard » on every screen but the welcome and the last one. */
export function canSkip(step: SetupStep): boolean {
  return step !== 'welcome' && step !== 'done';
}

const isStep = (v: unknown): v is SetupStep => typeof v === 'string' && (SETUP_STEPS as readonly string[]).includes(v);

/**
 * Step to show after a relaunch: the saved one, never past the voice while it still waits for its
 * pack (its « Plus tard » is saved; the others leave nothing to check).
 */
export function resumeStep(saved: unknown, ctx: SetupCtx): SetupStep {
  const target = typeof saved === 'string' && Object.hasOwn(RENAMED, saved) ? RENAMED[saved]! : saved;
  if (!isStep(target)) return 'welcome';
  // Every gate was met to reach it; only `setup_complete` is left.
  if (target === 'done') return 'done';
  let step: SetupStep = 'welcome';
  while (SETUP_STEPS.indexOf(step) < SETUP_STEPS.indexOf(target)) {
    if (voiceWaits(step, ctx)) return step;
    step = skipStep(step, ctx);
  }
  return step;
}

/** Permission cards, in order; the microphone only as a status when voice is on. */
export function permissionCards(ctx: SetupCtx): PermissionCard[] {
  const cards: PermissionCard[] = ctx.voiceSkipped ? ['accessibility', 'screenRecording'] : ['microphone', 'accessibility', 'screenRecording'];
  return cards.filter((c) => ctx.permissions[c] !== 'unsupported');
}

/** The permissions Ifa cannot act on the screen without. */
export const ESSENTIAL: readonly PermissionCard[] = ['accessibility', 'screenRecording'];

/** Lit Du marks (of eight) at `index` of `total` steps: none on the first, all on the last. */
export const duFilled = (index: number, total: number): number => (total > 1 ? Math.round((index * 8) / (total - 1)) : 8);
