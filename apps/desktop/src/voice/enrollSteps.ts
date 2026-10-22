import fr from '../i18n/fr.json';

/** Payload of the `voice-enroll` event. Mirrors `EnrollEvent` in `src-tauri/src/voice/enroll.rs`. */
export type EnrollEvent =
  | { kind: 'progress'; speechMs: number; targetMs: number }
  | { kind: 'phrase'; index: number; total: number; text: string }
  | { kind: 'retry'; index: number; reason: 'tooShort' }
  | { kind: 'wakeTake'; index: number; total: number; retry: boolean }
  | { kind: 'wakeHeard'; index: number; heard: boolean }
  | { kind: 'level'; level: number }
  | { kind: 'captured' }
  | { kind: 'failed'; message: string };

/** The « Ifa » takes: `heard` fills the ring, `misses` counts unheard takes (each one shakes it). */
export type WakeStep = {
  kind: 'wake';
  index: number;
  total: number;
  retry: boolean;
  heard: number;
  misses: number;
  /** Mic level 0..1. */
  level: number;
  /** The last take of the round was judged. */
  done: boolean;
  /** Outcome of the latest judged take of this round (`null` before the first). */
  last: 'heard' | 'missed' | null;
};

export type Step =
  | { kind: 'intro' }
  | { kind: 'reading'; progress: number }
  | { kind: 'phrase'; index: number; total: number; text: string; retry: boolean }
  | WakeStep
  | { kind: 'finishing'; wake?: WakeStep }
  | { kind: 'done' }
  | { kind: 'failed'; code: string };

/** Heard takes the core needs out of five (`WAKE_TAKES_HEARD` in `enroll.rs`). */
export const WAKE_TAKES_HEARD = 3;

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
    case 'wakeTake': {
      // Same round: keep the ring; a new round starts it over.
      const same = step.kind === 'wake' && step.retry === e.retry && !step.done;
      const kept = same ? step : { heard: 0, misses: 0, level: 0, last: null };
      return { ...kept, kind: 'wake', index: e.index, total: e.total, retry: e.retry, done: false };
    }
    case 'wakeHeard':
      if (step.kind !== 'wake') return step;
      return {
        ...step,
        heard: step.heard + (e.heard ? 1 : 0),
        misses: step.misses + (e.heard ? 0 : 1),
        done: e.index === step.total - 1,
        last: e.heard ? 'heard' : 'missed',
      };
    case 'level':
      return step.kind === 'wake' ? { ...step, level: e.level } : step;
    case 'failed':
      return { kind: 'failed', code: e.message };
    case 'captured':
      return step;
  }
}

/** Texts of an « Ifa » take, from fr.json: a different guide per take, the counter, the
 * retry warning and, once the round is judged, its outcome. */
export function wakeTakeText(step: WakeStep) {
  const t = fr.voice.enroll;
  const enough = step.heard >= WAKE_TAKES_HEARD;
  return {
    say: t.wakeGuides[step.index % t.wakeGuides.length],
    count: t.wakeCount.replace('{n}', String(step.heard)).replace('{total}', String(step.total)),
    warn: step.retry && !step.done ? t.wakeRetry : null,
    // After a missed first round the core starts the second at once: no outcome to show.
    outcome: !step.done ? null : enough ? t.wakeSuccess : step.retry ? t.wakeGiveUp : null,
    // Read by the polite live region after each judged take.
    announce:
      step.last === 'heard'
        ? t.wakeHeardTake.replace('{n}', String(step.heard)).replace('{total}', String(step.total))
        : step.last === 'missed'
          ? t.wakeMissed
          : '',
  };
}

/** The ring's segments: filled by heard takes; animated unless reduced motion is asked. */
export function ringSegments(step: WakeStep, reducedMotion: boolean) {
  return Array.from({ length: step.total }, (_, i) => {
    const filled = i < step.heard;
    return { filled, animate: filled && !reducedMotion };
  });
}
