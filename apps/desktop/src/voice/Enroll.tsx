import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import fr from '../i18n/fr.json';
import { INITIAL_STEP, reduceEnroll, wakeTakeText, type EnrollEvent, type Step } from './enrollSteps';

const t = fr.voice.enroll;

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
    setStep({ kind: 'finishing' });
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
  const wake = step.kind === 'wake' ? wakeTakeText(step) : null;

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
          <p>{wake.say}</p>
          <p className="muted">{wake.count}</p>
          {wake.warn && <p className="warn">{wake.warn}</p>}
          <button onClick={cancel}>{t.cancel}</button>
        </>
      )}
      {step.kind === 'finishing' && (
        <>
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
