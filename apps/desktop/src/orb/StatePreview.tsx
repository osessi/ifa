import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import fr from '../i18n/fr.json';
import { Orb, createOrbInput } from './Orb';
import { HAPPY_MS, type EyeStyle, type RestPref } from './look';
import type { OrbState } from './orbState';

/** The states the preview plays; `happy` is the rest look with the eyes of a click. */
export const PREVIEW_STATES = ['sleeping', 'listening', 'speaking', 'thinking', 'acting', 'consulting', 'happy', 'offline', 'error'] as const;
export type PreviewState = (typeof PREVIEW_STATES)[number];

/** With nothing chosen for this long, the preview settles back at rest. */
export const SETTLE_MS = 8000;
/** Pause between two happy looks while « Content » stays chosen. */
const HAPPY_AGAIN_MS = 700;
const STEP: Record<string, number> = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };
const t = fr.settings.general;

/**
 * « Aperçu des états »: a live orb (same renderer, current eyes, accent and rest) that plays the
 * chosen state here only; the orb on the desktop, the voice and the agent never hear of it.
 */
export function StatePreview({ eyes, rest }: { eyes: EyeStyle; rest: RestPref }) {
  const [shown, setShown] = useState<PreviewState>('sleeping');
  const input = useRef(createOrbInput()).current;
  const chips = useRef<HTMLDivElement>(null);

  // « Content »: the happy eyes again and again while chosen (once with reduced motion: the orb snaps).
  useEffect(() => {
    if (shown !== 'happy') return;
    let id = 0;
    const play = () => {
      input.happyAt = performance.now();
      input.wake();
      if (!document.documentElement.hasAttribute('data-reduce-motion')) id = window.setTimeout(play, HAPPY_MS + HAPPY_AGAIN_MS);
    };
    play();
    return () => window.clearTimeout(id);
  }, [shown, input]);

  const choose = (s: PreviewState) => setShown(s);
  // A chosen state plays a while, then the orb settles at rest (no endless animation in the settings).
  useEffect(() => {
    if (shown === 'sleeping') return;
    const id = window.setTimeout(() => setShown('sleeping'), SETTLE_MS);
    return () => window.clearTimeout(id);
  }, [shown]);
  const onKeyDown = (e: KeyboardEvent) => {
    const step = STEP[e.key];
    if (!step) return;
    e.preventDefault();
    const next = (PREVIEW_STATES.indexOf(shown) + step + PREVIEW_STATES.length) % PREVIEW_STATES.length;
    choose(PREVIEW_STATES[next]!);
    chips.current?.querySelectorAll<HTMLButtonElement>('[role="radio"]')[next]?.focus();
  };
  const state: OrbState = shown === 'happy' ? 'sleeping' : shown;
  return (
    <div className="state-preview">
      <div className="state-preview-orb">
        <Orb state={state} label={t.statePick[shown]} input={input} eyes={eyes} rest={rest} decorative pauseUnseen />
      </div>
      <div className="state-preview-side">
        <div ref={chips} className="state-chips" role="radiogroup" aria-label={t.states} onKeyDown={onKeyDown}>
          {PREVIEW_STATES.map((s) => (
            <button
              key={s}
              type="button"
              role="radio"
              className="state-chip"
              aria-checked={s === shown}
              tabIndex={s === shown ? 0 : -1}
              onClick={() => choose(s)}
            >
              {t.statePick[s]}
            </button>
          ))}
        </div>
        <p className="hint state-caption" aria-live="polite">
          {t.stateCaption[shown]}
        </p>
      </div>
    </div>
  );
}
