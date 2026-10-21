import { useEffect, useState } from 'react';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import type { VoiceEvent } from '@ifa/protocol';
import fr from '../../i18n/fr.json';
import { Button } from '../../ui/Button';
import { Kbd } from '../../ui/Kbd';
import { StepFrame, type Nav } from '../StepFrame';

const t = fr.setup.wake;
/** The owner has this long to try; a later answer still runs, but the screen asks again. */
export const WAKE_TEST_MS = 60_000;

/** « Ifa, quelle heure est-il ? »: the real turn runs and the bubble answers; this screen only
 *  notes a verified command (or a refused voice). */
export function WakeTest({ nav, onNext, shortcut }: { nav: Nav; onNext: () => void; shortcut: string }) {
  const [state, setState] = useState<'listening' | 'heard' | 'rejected' | 'timeout'>('listening');
  const [round, setRound] = useState(0);

  useEffect(() => {
    let over = false;
    const timer = window.setTimeout(() => {
      over = true;
      setState((s) => (s === 'heard' ? s : 'timeout'));
    }, WAKE_TEST_MS);
    const unlisten = getCurrentWebviewWindow().listen<VoiceEvent>('voice-event', ({ payload: e }) => {
      if (over) return;
      if (e.kind === 'utterance') {
        over = true;
        window.clearTimeout(timer);
        setState('heard');
      } else if (e.kind === 'rejected') setState('rejected');
    });
    return () => {
      window.clearTimeout(timer);
      void unlisten.then((f) => f());
    };
  }, [round]);

  const [before, after] = t.orType.split('{shortcut}');
  return (
    <StepFrame title={t.title} body={t.body} nav={nav} onNext={onNext} nextDisabled={state !== 'heard'}>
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
      <p className="ui-hint">
        {before}
        <Kbd shortcut={shortcut} />
        {after}
      </p>
    </StepFrame>
  );
}
