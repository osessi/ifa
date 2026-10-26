import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { useA11y } from '../theme/theme';
import { Button } from '../ui/Button';
import { ProgressRing } from '../ui/ProgressRing';
import { INITIAL_STEP, reduceEnroll, ringSegments, wakeTakeText, type EnrollEvent, type Step, type WakeStep } from './enrollSteps';
import './enroll.css';

const t = fr.voice.enroll;
/** About how long reading the text aloud takes (≈ 16 characters a second): after that, the
 *  owner is asked to keep talking if the bar is not full yet. */
export const READ_TEXT_MS = Math.round((t.text.length / 16) * 1000);

const R = 54;
const C = 2 * Math.PI * R;
const GAP = 7;
const SHAKE = [{ transform: 'translateX(0)' }, { transform: 'translateX(-4px)' }, { transform: 'translateX(4px)' }, { transform: 'translateX(0)' }];
const PULSE = [{ transform: 'scale(1)' }, { transform: 'scale(1.06)' }, { transform: 'scale(1)' }];

/** Touch ID–style ring: five arcs around a disc that follows the mic level. A heard take fills
 *  its arc and the disc pulses once; a missed take flashes the next arc and shakes the ring;
 *  `joined` draws one full ring and a check mark. Reduced motion: instant, still. */
export function WakeRing({ step, joined = false, reduced }: { step: WakeStep; joined?: boolean; reduced: boolean }) {
  const ring = useRef<HTMLDivElement>(null);
  const disc = useRef<SVGGElement>(null);
  const [flash, setFlash] = useState(false);

  useEffect(() => {
    if (step.misses === 0 || reduced) return;
    ring.current?.animate?.(SHAKE, { duration: 400, easing: 'ease-in-out' });
    setFlash(true);
    const off = window.setTimeout(() => setFlash(false), 400);
    return () => window.clearTimeout(off);
  }, [step.misses, reduced]);
  useEffect(() => {
    if (step.heard > 0 && !reduced) disc.current?.animate?.(PULSE, { duration: 400, easing: 'ease-out' });
  }, [step.heard, reduced]);

  const part = C / step.total;
  const len = part - GAP;
  const label = fmt(t.wakeRingLabel, { n: step.heard, total: step.total });
  return (
    <div ref={ring} className="wake-ring" role="img" aria-label={joined ? t.itsYou : label}>
      <svg viewBox="0 0 132 132" width="132" height="132" aria-hidden="true">
        <g ref={disc} className="wake-disc">
          <circle
            className={`wake-level${reduced ? ' still' : ''}`}
            cx="66"
            cy="66"
            r="42"
            style={{ transform: `scale(${joined ? 1 : 0.55 + 0.45 * step.level})` }}
          />
        </g>
        {joined ? (
          <>
            <circle className="wake-full" cx="66" cy="66" r={R} />
            <path className="wake-check" pathLength={1} d="M48 67 l12 12 l24 -26" />
          </>
        ) : (
          ringSegments(step, reduced).map((seg, i) => {
            const rotate = `rotate(${-90 + ((i * part + GAP / 2) / C) * 360} 66 66)`;
            return (
              <g key={i} transform={rotate}>
                <circle
                  className={`wake-track${flash && i === step.heard ? ' missed' : ''}`}
                  cx="66"
                  cy="66"
                  r={R}
                  strokeDasharray={`${len} ${C}`}
                />
                <circle
                  className={`wake-arc${seg.filled ? ' filled' : ''}${seg.animate ? ' animate' : ''}`}
                  cx="66"
                  cy="66"
                  r={R}
                  strokeDasharray={`${len} ${C}`}
                  strokeDashoffset={seg.filled ? 0 : len}
                />
              </g>
            );
          })
        )}
      </svg>
      {!joined && <span className="wake-count">{wakeTakeText(step).count}</span>}
    </div>
  );
}

/** Maps a core error code (`ENROLL_ERROR_CODES` in `src-tauri/src/voice.rs`) to a message. */
function enrollErrorText(code: string): string {
  const errors: Record<string, string> = t.errors;
  return Object.hasOwn(errors, code) ? errors[code] : t.failed;
}

/** The voice pack: `ready`, or `running` at `pct` (0..1, `null` while unknown). */
export interface PackState {
  ready: boolean;
  running: boolean;
  pct: number | null;
}

/**
 * Voice enrollment, shared by the enroll window and the setup assistant: free reading, the test
 * phrases, five « Ifa » takes, calibration. The microphone prompt only follows « Commencer ».
 * `onDone` runs once the voiceprint is stored. Without `pack`, the voice pack is taken as ready.
 */
export function EnrollFlow({ onDone, pack }: { onDone: () => void; pack?: PackState }) {
  const [step, setStep] = useState<Step>(INITIAL_STEP);
  const finishing = useRef(false);
  const active = useRef(false);
  const { reduceMotion: reduced } = useA11y();
  // The text is read but the bar is not full: keep talking. `needMore`: seconds of speech still
  // missing after « J'ai fini ».
  const [textDone, setTextDone] = useState(false);
  const [needMore, setNeedMore] = useState<number | null>(null);
  const reading = step.kind === 'reading';
  useEffect(() => {
    setTextDone(false);
    setNeedMore(null);
    if (!reading) return;
    const id = window.setTimeout(() => setTextDone(true), READ_TEXT_MS);
    return () => window.clearTimeout(id);
  }, [reading]);
  const doneReading = async () => {
    const r = await invoke<{ ok: boolean; missingSec: number }>('voice_enroll_done_reading').catch(() => null);
    if (r && !r.ok) setNeedMore(r.missingSec);
  };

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

  // Leaving mid-way (« Retour », « Plus tard ») stops the recording.
  active.current = step.kind !== 'intro' && step.kind !== 'done' && step.kind !== 'failed';
  useEffect(
    () => () => {
      if (active.current) void invoke('voice_enroll_cancel').catch(() => undefined);
    },
    [],
  );

  const doneSent = useRef(false);
  useEffect(() => {
    if (step.kind === 'done' && !doneSent.current) {
      doneSent.current = true;
      onDone();
    }
  }, [step.kind, onDone]);

  const start = async () => {
    try {
      setStep({ kind: 'reading', progress: 0 });
      await invoke('voice_enroll_start');
    } catch (e) {
      setStep({ kind: 'failed', code: String(e) });
    }
  };
  const cancel = () => {
    void invoke('voice_enroll_cancel').catch(() => undefined);
    setStep({ kind: 'intro' });
  };
  const cancelButton = (
    <Button variant="secondary" onClick={cancel}>
      {t.cancel}
    </Button>
  );
  const packReady = pack?.ready ?? true;
  const preparing = fmt(t.preparing, { pct: Math.round((pack?.pct ?? 0) * 100) });
  const wake = step.kind === 'wake' ? step : step.kind === 'finishing' ? step.wake : undefined;
  const text = wake ? wakeTakeText(wake) : null;

  return (
    <div className="enroll-flow">
      {(step.kind === 'intro' || step.kind === 'reading') && (
        <>
          <p className="enroll-note">{t.intro}</p>
          <blockquote className="enroll-text">{t.text}</blockquote>
          {step.kind === 'intro' ? (
            <div className="enroll-actions">
              <Button variant="primary" disabled={!packReady} onClick={() => void start()}>
                {t.start}
              </Button>
              {!packReady && (
                <span className="enroll-preparing" role="status">
                  {pack?.running ? (
                    <>
                      <ProgressRing value={pack.pct} label={preparing} />
                      {preparing}
                    </>
                  ) : (
                    t.notDownloaded
                  )}
                </span>
              )}
            </div>
          ) : (
            <>
              <progress max={1} value={step.progress} aria-label={t.listening} />
              {(textDone || needMore !== null) && (
                <p className="enroll-note" role="status">
                  {needMore !== null ? fmt(t.needMore, { seconds: needMore }) : t.keepTalking}
                </p>
              )}
              <div className="enroll-actions">
                <Button variant="primary" onClick={() => void doneReading()}>
                  {t.doneReading}
                </Button>
                {cancelButton}
              </div>
            </>
          )}
        </>
      )}
      {step.kind === 'phrase' && (
        <>
          <p className="enroll-note">{t.phrasesIntro}</p>
          <p className="enroll-note">{t.phraseOf.replace('{n}', String(step.index + 1)).replace('{total}', String(step.total))}</p>
          <p className="enroll-phrase">{step.text}</p>
          {step.retry && <p className="enroll-warn">{t.phraseTooShort}</p>}
          {cancelButton}
        </>
      )}
      {wake && text && (
        <>
          <WakeRing step={wake} reduced={reduced} />
          <p className="wake-say">{text.outcome ?? text.say}</p>
          {step.kind === 'wake' && !text.outcome && <p className="wake-hint">{t.wakeHint}</p>}
          {reduced && wake.last === 'missed' && !text.outcome && <p className="enroll-warn wake-hint">{t.wakeMissed}</p>}
          {text.warn && <p className="enroll-warn">{text.warn}</p>}
        </>
      )}
      {step.kind === 'finishing' && <p className="enroll-note">{t.finishing}</p>}
      {(step.kind === 'wake' || step.kind === 'finishing') && cancelButton}
      {step.kind === 'done' && (
        <>
          <WakeRing step={{ kind: 'wake', index: 4, total: 5, retry: false, heard: 5, misses: 0, level: 0, done: true, last: null }} joined reduced={reduced} />
          <p className="enroll-done">{t.itsYou}</p>
        </>
      )}
      {step.kind === 'failed' && (
        <>
          <p className="enroll-warn">{enrollErrorText(step.code)}</p>
          <div className="enroll-actions">
            {step.code === 'micDenied' && (
              <Button variant="secondary" onClick={() => void invoke('voice_open_mic_settings').catch(() => undefined)}>
                {fr.voice.settings.openMicSettings}
              </Button>
            )}
            <Button variant="primary" onClick={() => void start()}>
              {t.retry}
            </Button>
          </div>
        </>
      )}
      <p className="visually-hidden" aria-live="polite">
        {text?.announce ?? ''}
      </p>
    </div>
  );
}
