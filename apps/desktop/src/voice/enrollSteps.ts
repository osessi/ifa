import fr from '../i18n/fr.json';

/** Payload of the `voice-enroll` event. Mirrors `EnrollEvent` in `src-tauri/src/voice/enroll.rs`. */
export type EnrollEvent =
  | { kind: 'progress'; speechMs: number; targetMs: number }
  | { kind: 'phrase'; index: number; total: number; text: string }
  | { kind: 'retry'; index: number; reason: 'tooShort' }
  | { kind: 'wakeTake'; index: number; total: number; retry: boolean }
  | { kind: 'captured' }
  | { kind: 'failed'; message: string };

export type Step =
  | { kind: 'intro' }
  | { kind: 'reading'; progress: number }
  | { kind: 'phrase'; index: number; total: number; text: string; retry: boolean }
  | { kind: 'wake'; index: number; total: number; retry: boolean }
  | { kind: 'finishing' }
  | { kind: 'done' }
  | { kind: 'failed'; code: string };

export const INITIAL_STEP: Step = { kind: 'intro' };

/** Step shown after a core event (`captured` is handled by the window: it finishes). */
export function reduceEnroll(step: Step, e: EnrollEvent): Step {
  switch (e.kind) {
    case 'progress':
      return { kind: 'reading', progress: Math.min(1, e.speechMs / e.targetMs) };
    case 'phrase':
      return { kind: 'phrase', index: e.index, total: e.total, text: e.text, retry: false };
    case 'retry':
      return step.kind === 'phrase' ? { ...step, retry: true } : step;
    case 'wakeTake':
      return { kind: 'wake', index: e.index, total: e.total, retry: e.retry };
    case 'failed':
      return { kind: 'failed', code: e.message };
    case 'captured':
      return step;
  }
}

/** Texts of an « Ifa » take, from fr.json. */
export function wakeTakeText(step: Extract<Step, { kind: 'wake' }>) {
  const t = fr.voice.enroll;
  return {
    say: t.wakeSay,
    count: t.wakeOf.replace('{n}', String(step.index + 1)).replace('{total}', String(step.total)),
    warn: step.retry ? t.wakeRetry : null,
  };
}
