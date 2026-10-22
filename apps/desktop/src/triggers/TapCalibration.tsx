import { invoke } from '@tauri-apps/api/core';
import fr from '../i18n/fr.json';
import { heardLabel, type TriggersEvent, type TriggersState } from './triggersStore';

const t = fr.triggers.taps;

/** « Tester »: what the microphone hears, live (nothing fires); with two channels, the three-knock left calibration. */
export function TapCalibration({ s, dispatch }: { s: TriggersState; dispatch: (ev: TriggersEvent) => void }) {
  const test = (on: boolean) =>
    void invoke('taps_calibrate', { on })
      .then(() => dispatch({ kind: 'testing', on }))
      .catch(() => undefined);
  const learnLeft = () =>
    void invoke<boolean>('taps_calibrate_side', { on: true })
      .then((ok) => dispatch({ kind: ok ? 'side_waiting' : 'side_unavailable' }))
      .catch(() => dispatch({ kind: 'side_unavailable' }));
  return (
    <div className="tap-test">
      <div className="actions actions-start">
        <button type="button" className="btn" aria-pressed={s.testing} onClick={() => test(!s.testing)}>
          {s.testing ? t.stopTest : t.test}
        </button>
        {s.testing && (
          <button type="button" className="btn" onClick={learnLeft} disabled={s.side === 'waiting'}>
            {t.calibrate}
          </button>
        )}
      </div>
      {s.testing && <p className="hint">{t.testHint}</p>}
      {s.side === 'waiting' && <p className="note">{t.calibrateHint}</p>}
      {s.side === 'ok' && <p className="note">{t.calibrated}</p>}
      {s.side === 'failed' && <p className="note note-warn">{t.calibrateFailed}</p>}
      {s.side === 'unavailable' && <p className="note note-warn">{t.noSide}</p>}
      {s.testing && (
        <ul className="list" aria-live="polite">
          {s.heard.length === 0 ? (
            <li className="list-row muted">{t.nothingHeard}</li>
          ) : (
            s.heard.map((h, i) => (
              <li key={i} className="list-row">
                {heardLabel(h)}
              </li>
            ))
          )}
        </ul>
      )}
    </div>
  );
}
