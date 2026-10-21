import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import fr from '../i18n/fr.json';
import {
  INITIAL_STEP,
  prefersReducedMotion,
  reduceEnroll,
  ringSegments,
  wakeTakeText,
  type EnrollEvent,
  type Step,
  type WakeStep,
} from './enrollSteps';

const t = fr.voice.enroll;

const RING_R = 52;
const RING_C = 2 * Math.PI * RING_R;

/** Touch ID–style ring: one segment per take, filled when the take is heard; a gentle shake
 * for a missed take; the inner disc follows the mic level. No motion with « Reduce motion ». */
function WakeRing({ step }: { step: WakeStep }) {
  const reduced = prefersReducedMotion();
  const ring = useRef<HTMLDivElement>(null);
  // A missed take: a gentle shake (the Web Animations API replays it without remounting).
  useEffect(() => {
    if (step.misses > 0 && !reduced) {
      ring.current?.animate(
        [{ transform: 'translateX(0)' }, { transform: 'translateX(-4px)' }, { transform: 'translateX(4px)' }, { transform: 'translateX(0)' }],
        { duration: 400, easing: 'ease-in-out' },
      );
    }
  }, [step.misses, reduced]);
  const part = RING_C / step.total;
  const gap = 6;
  const label = t.wakeRingLabel.replace('{n}', String(step.heard)).replace('{total}', String(step.total));
  return (
    <div ref={ring} className="wake-ring" role="img" aria-label={label}>
      <svg viewBox="0 0 120 120" width="120" height="120" aria-hidden="true">
        <circle
          className={`wake-level${reduced ? ' still' : ''}`}
          cx="60"
          cy="60"
          r="40"
          style={{ transform: `scale(${0.55 + 0.45 * step.level})` }}
        />
        <g transform="rotate(-90 60 60)">
          {ringSegments(step, reduced).map((seg, i) => (
            <circle
              key={i}
              className={`wake-seg${seg.filled ? ' filled' : ''}${seg.animate ? ' animate' : ''}`}
              cx="60"
              cy="60"
              r={RING_R}
              strokeDasharray={`${part - gap} ${RING_C - part + gap}`}
              strokeDashoffset={-(i * part + gap / 2)}
            />
          ))}
        </g>
      </svg>
      <span className="wake-count">{wakeTakeText(step).count}</span>
    </div>
  );
}

/** Maps a core error code (`ENROLL_ERROR_CODES` in `src-tauri/src/voice.rs`) to a message. */
function enrollErrorText(code: string): string {
  const errors: Record<string, string> = t.errors;
  return Object.hasOwn(errors, code) ? errors[code] : t.failed;
}

/** Enrollment window: 30 s of free reading, then each test phrase, the « Ifa » takes (with
 * the step 2b wake models), then calibration. */
export function Enroll() {
  const [step, setStep] = useState<Step>(INITIAL_STEP);
  const finishing = useRef(false);

  const finish = useCallback(async () => {
    if (finishing.current) return;
    finishing.current = true;
    // The « Ifa » ring stays, with its outcome, while the voice is calibrated.
    setStep((s) => ({ kind: 'finishing', wake: s.kind === 'wake' ? s : undefined }));
    try {
      await invoke('voice_enroll_finish');
      // Stored, even if a cancel arrived too late to stop it: say so.
      setStep({ kind: 'done' });
    } catch (e) {
      const code = String(e);
      setStep(code === 'cancelled' ? { kind: 'intro' } : { kind: 'failed', code });
    } finally {
      finishing.current = false;
    }
  }, []);

  useEffect(() => {
    // Scoped to this window: the core sends enrollment events to it alone.
    const unlisten = getCurrentWebviewWindow().listen<EnrollEvent>('voice-enroll', ({ payload: e }) => {
      if (e.kind === 'captured') void finish();
      else setStep((s) => reduceEnroll(s, e));
    });
    return () => void unlisten.then((f) => f());
  }, [finish]);

  const start = async () => {
    try {
      setStep({ kind: 'reading', progress: 0 });
      await invoke('voice_enroll_start');
    } catch (e) {
      setStep({ kind: 'failed', code: String(e) });
    }
  };
  const cancel = () => {
    void invoke('voice_enroll_cancel');
    setStep({ kind: 'intro' });
  };
  const close = () => void import('@tauri-apps/api/window').then((w) => w.getCurrentWindow().close());
  const wake = step.kind === 'wake' ? { step, text: wakeTakeText(step) } : null;
  const ended = step.kind === 'finishing' && step.wake ? { step: step.wake, text: wakeTakeText(step.wake) } : null;

  return (
    <main className="panel">
      <h1>{t.title}</h1>
      {step.kind === 'intro' && (
        <>
          <p>{t.intro}</p>
          <blockquote>{t.text}</blockquote>
          <button onClick={() => void start()}>{t.start}</button>
        </>
      )}
      {step.kind === 'reading' && (
        <>
          <p>{t.intro}</p>
          <blockquote>{t.text}</blockquote>
          <progress max={1} value={step.progress} aria-label={t.listening} />
          <button onClick={cancel}>{t.cancel}</button>
        </>
      )}
      {step.kind === 'phrase' && (
        <>
          <p>{t.phrasesIntro}</p>
          <p className="muted">
            {t.phraseOf.replace('{n}', String(step.index + 1)).replace('{total}', String(step.total))}
          </p>
          <p className="phrase">{step.text}</p>
          {step.retry && <p className="warn">{t.phraseTooShort}</p>}
          <button onClick={cancel}>{t.cancel}</button>
        </>
      )}
      {wake && (
        <>
          <WakeRing step={wake.step} />
          <p className="phrase">{wake.text.outcome ?? wake.text.say}</p>
          {!wake.text.outcome && <p className="muted">{t.wakeHint}</p>}
          {wake.text.warn && <p className="warn">{wake.text.warn}</p>}
          <button onClick={cancel}>{t.cancel}</button>
        </>
      )}
      {step.kind === 'finishing' && (
        <>
          {ended && (
            <>
              <WakeRing step={ended.step} />
              {ended.text.outcome && <p className="phrase">{ended.text.outcome}</p>}
            </>
          )}
          <p>{t.finishing}</p>
          <button onClick={cancel}>{t.cancel}</button>
        </>
      )}
      {step.kind === 'done' && (
        <>
          <p>{t.done}</p>
          <button onClick={close}>{t.close}</button>
        </>
      )}
      {step.kind === 'failed' && (
        <>
          <p className="warn">{enrollErrorText(step.code)}</p>
          {step.code === 'micDenied' && (
            <button onClick={() => void invoke('voice_open_mic_settings')}>{fr.voice.settings.openMicSettings}</button>
          )}
          <button onClick={() => void start()}>{t.retry}</button>
        </>
      )}
    </main>
  );
}
