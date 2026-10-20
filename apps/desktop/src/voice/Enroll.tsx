import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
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
  | { kind: 'failed'; message: string };

const t = fr.voice.enroll;

/** Maps a core error code to a readable message. */
function errorText(message: string): string {
  if (message === 'micDenied') return t.micDenied;
  if (message === 'modelsMissing') return fr.voice.disabled.modelsMissing;
  if (message === 'engineUnavailable') return fr.voice.settings.engineUnavailable;
  if (message === 'authFailed') return t.authFailed;
  return t.failed.replace('{message}', message);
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
      setStep({ kind: 'done' });
    } catch (e) {
      if (String(e) !== 'cancelled') setStep({ kind: 'failed', message: errorText(String(e)) });
    } finally {
      finishing.current = false;
    }
  }, []);

  useEffect(() => {
    const unlisten = listen<EnrollEvent>('voice-enroll', ({ payload: e }) => {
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
          setStep({ kind: 'failed', message: errorText(e.message) });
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
      setStep({ kind: 'failed', message: errorText(String(e)) });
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
      {step.kind === 'finishing' && <p>{t.finishing}</p>}
      {step.kind === 'done' && (
        <>
          <p>{t.done}</p>
          <button onClick={close}>{t.close}</button>
        </>
      )}
      {step.kind === 'failed' && (
        <>
          <p className="warn">{step.message}</p>
          {step.message === t.micDenied && (
            <button onClick={() => void invoke('voice_open_mic_settings')}>{fr.voice.settings.openMicSettings}</button>
          )}
          <button onClick={() => void start()}>{t.retry}</button>
        </>
      )}
    </main>
  );
}
