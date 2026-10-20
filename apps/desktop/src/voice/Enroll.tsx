import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import fr from '../i18n/fr.json';

/** Payload of the `voice-enroll` event. Mirrors `EnrollEvent` in `src-tauri/src/voice/enroll.rs`. */
export type EnrollEvent =
  | { kind: 'progress'; speechMs: number; targetMs: number }
  | { kind: 'phrase'; index: number; total: number; text: string }
  | { kind: 'retry'; index: number; reason: 'tooShort' }
  | { kind: 'captured' }
  | { kind: 'failed'; message: string };

type Step =
  | { kind: 'intro' }
  | { kind: 'reading'; progress: number }
  | { kind: 'phrase'; index: number; total: number; text: string; retry: boolean }
  | { kind: 'finishing' }
  | { kind: 'done' }
  | { kind: 'failed'; code: string };

const t = fr.voice.enroll;

/** Maps a core error code (`ENROLL_ERROR_CODES` in `src-tauri/src/voice.rs`) to a message. */
function enrollErrorText(code: string): string {
  const errors: Record<string, string> = t.errors;
  return Object.hasOwn(errors, code) ? errors[code] : t.failed;
}

/** Enrollment window: 30 s of free reading, then each test phrase, then calibration. */
export function Enroll() {
  const [step, setStep] = useState<Step>({ kind: 'intro' });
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
      switch (e.kind) {
        case 'progress':
          setStep({ kind: 'reading', progress: Math.min(1, e.speechMs / e.targetMs) });
          break;
        case 'phrase':
          setStep({ kind: 'phrase', index: e.index, total: e.total, text: e.text, retry: false });
          break;
        case 'retry':
          setStep((s) => (s.kind === 'phrase' ? { ...s, retry: true } : s));
          break;
        case 'captured':
          void finish();
          break;
        case 'failed':
          setStep({ kind: 'failed', code: e.message });
          break;
      }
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
