/** Setup assistant flow (pure): step order, gates, skips and resume after a relaunch. */
import type { PresetId } from '@ifa/protocol';

export const SETUP_STEPS = ['welcome', 'look', 'privacy', 'models', 'voice', 'permissions', 'wake', 'done'] as const;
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

/** The wake test needs an enrolled voice. */
const showsWake = (ctx: SetupCtx): boolean => !ctx.voiceSkipped && ctx.enrolled;

/** Step left unvisited by the given context. */
const hidden = (step: SetupStep, ctx: SetupCtx): boolean => step === 'wake' && !showsWake(ctx);

/** The current step cannot be left forward yet. */
function blocked(step: SetupStep, ctx: SetupCtx): boolean {
  if (step === 'models') return ctx.preset === null;
  // The voice step shows the pack's progress; it is never skipped silently.
  if (step === 'voice') return !ctx.voiceSkipped && !ctx.voicePackReady;
  return false;
}

function move(step: SetupStep, ctx: SetupCtx, by: 1 | -1): SetupStep {
  let i = SETUP_STEPS.indexOf(step) + by;
  while (i > 0 && i < SETUP_STEPS.length - 1 && hidden(SETUP_STEPS[i], ctx)) i += by;
  return SETUP_STEPS[Math.min(Math.max(i, 0), SETUP_STEPS.length - 1)];
}

export function nextStep(step: SetupStep, ctx: SetupCtx): SetupStep {
  return blocked(step, ctx) ? step : move(step, ctx, 1);
}

export function prevStep(step: SetupStep, ctx: SetupCtx): SetupStep {
  return move(step, ctx, -1);
}

/** Owner decision 5: « Plus tard » on the voice, each permission card and the wake test. */
export function canSkip(step: SetupStep): boolean {
  return step === 'voice' || step === 'permissions' || step === 'wake';
}

const isStep = (v: unknown): v is SetupStep => typeof v === 'string' && (SETUP_STEPS as readonly string[]).includes(v);

/** Step to show after a relaunch: the saved one, never past a gate the context no longer meets. */
export function resumeStep(saved: unknown, ctx: SetupCtx): SetupStep {
  if (!isStep(saved)) return 'welcome';
  // Every gate was met to reach it; only `setup_complete` is left.
  if (saved === 'done') return 'done';
  const target = SETUP_STEPS.indexOf(saved);
  let step: SetupStep = 'welcome';
  while (SETUP_STEPS.indexOf(step) < target) {
    const next = nextStep(step, ctx);
    if (next === step) return step;
    step = next;
  }
  return step;
}

/** Permission cards, in order; the microphone only as a status when voice is on. */
export function permissionCards(ctx: SetupCtx): PermissionCard[] {
  const cards: PermissionCard[] = ctx.voiceSkipped ? ['accessibility', 'screenRecording'] : ['microphone', 'accessibility', 'screenRecording'];
  return cards.filter((c) => ctx.permissions[c] !== 'unsupported');
}
