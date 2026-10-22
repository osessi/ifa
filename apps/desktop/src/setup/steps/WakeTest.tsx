import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import type { VoiceDisabledReason, VoiceEvent, VoiceStateName } from '@ifa/protocol';
import fr from '../../i18n/fr.json';
import { fmt } from '../../i18n/format';
import { Button } from '../../ui/Button';
import { Kbd } from '../../ui/Kbd';
import { StepFrame, type Nav } from '../StepFrame';

const t = fr.setup.wake;
/** The owner has this long to try; a later answer still runs, but the screen asks again. */
export const WAKE_TEST_MS = 60_000;

type Engine = { state: VoiceStateName; reason?: VoiceDisabledReason };

/** « Ifa, quelle heure est-il ? »: the real turn runs and the bubble answers; this screen only
 *  notes a verified command (text-free `commandAccepted`) or a refused voice, and says why the
 *  engine cannot listen when it is off. */
export function WakeTest({ nav, onNext, onVoice, shortcut }: { nav: Nav; onNext: () => void; onVoice: () => void; shortcut: string }) {
  const [state, setState] = useState<'listening' | 'heard' | 'rejected' | 'timeout'>('listening');
  const [engine, setEngine] = useState<Engine | null>(null);
  const [round, setRound] = useState(0);

  useEffect(() => {
    const read = () =>
      invoke<Engine>('voice_status')
        .then((s) => setEngine({ state: s.state, reason: s.reason }))
        .catch(() => undefined);
    void read();
    const unlisten = getCurrentWebviewWindow().listen<VoiceEvent>('voice-event', ({ payload: e }) => {
      if (e.kind === 'state') setEngine({ state: e.state, reason: e.reason });
    });
    return () => void unlisten.then((f) => f());
  }, []);

  useEffect(() => {
    let heard = false;
    const timer = window.setTimeout(() => setState((s) => (s === 'listening' ? 'timeout' : s)), WAKE_TEST_MS);
    const unlisten = getCurrentWebviewWindow().listen<VoiceEvent>('voice-event', ({ payload: e }) => {
      if (heard) return;
      if (e.kind === 'commandAccepted') {
        heard = true;
        window.clearTimeout(timer);
        setState('heard');
        // Heard but not recognised: worth saying even after the timeout.
      } else if (e.kind === 'rejected') setState('rejected');
    });
    return () => {
      window.clearTimeout(timer);
      void unlisten.then((f) => f());
    };
  }, [round]);

  const off = state !== 'heard' && engine?.state === 'disabled';
  const [before, after] = t.orType.split('{shortcut}');
  return (
    <StepFrame title={t.title} body={t.body} nav={nav} onNext={onNext} nextDisabled={state !== 'heard'}>
      {off ? (
        <>
          <p className="setup-wake setup-wake-rejected" role="status">
            {fmt(t.disabled, { reason: engine.reason ? fr.voice.disabled[engine.reason] : fr.voice.disabled.engineUnavailable })}
          </p>
          {engine.reason === 'micUnavailable' ? (
            <Button variant="secondary" onClick={() => void invoke('voice_open_mic_settings').catch(() => undefined)}>
              {fr.voice.settings.openMicSettings}
            </Button>
          ) : (
            <Button variant="secondary" onClick={onVoice}>
              {t.backToVoice}
            </Button>
          )}
        </>
      ) : (
        <>
          <p className={`setup-wake setup-wake-${state}`} role="status">
            {t[state]}
          </p>
          {state === 'timeout' && (
            <Button
              variant="secondary"
              onClick={() => {
                setState('listening');
                setRound((r) => r + 1);
              }}
            >
              {t.retry}
            </Button>
          )}
        </>
      )}
      <p className="ui-hint">
        {before}
        <Kbd shortcut={shortcut} />
        {after}
      </p>
    </StepFrame>
  );
}
