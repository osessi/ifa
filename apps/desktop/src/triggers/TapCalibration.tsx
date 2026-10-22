import { invoke } from '@tauri-apps/api/core';
import fr from '../i18n/fr.json';
import { Button } from '../ui/Button';
import { SettingRow } from '../ui/Group';
import { heardLabel, type TriggersEvent, type TriggersState } from './triggersStore';

const t = fr.triggers.taps;
const SIDE_NOTES = { idle: null, waiting: t.calibrateHint, ok: t.calibrated, failed: t.calibrateFailed, unavailable: t.noSide } as const;

/**
 * « Essayer les gestes »: what the microphone hears, live (nothing fires); with two channels, « Apprendre la gauche »
 * (three knocks on the left).
 */
export function TapCalibration({ s, dispatch }: { s: TriggersState; dispatch: (ev: TriggersEvent) => void }) {
  const test = (on: boolean) =>
    void invoke('taps_calibrate', { on })
      .then(() => dispatch({ kind: 'testing', on }))
      .catch(() => undefined);
  const learnLeft = () =>
    void invoke<boolean>('taps_calibrate_side', { on: true })
      .then((ok) => dispatch({ kind: ok ? 'side_waiting' : 'side_unavailable' }))
      .catch(() => dispatch({ kind: 'side_unavailable' }));
  const sideNote = SIDE_NOTES[s.side];
  return (
    <SettingRow
      id="triggers.taps_test"
      label={t.testTitle}
      hint={sideNote ?? (s.testing ? t.testHint : undefined)}
      control={
        <span className="row-controls">
          {s.testing && (
            <Button variant="secondary" onClick={learnLeft} disabled={s.side === 'waiting'}>
              {t.calibrate}
            </Button>
          )}
          <Button variant="secondary" aria-pressed={s.testing} onClick={() => test(!s.testing)}>
            {s.testing ? t.stopTest : t.test}
          </Button>
        </span>
      }
    >
      {s.testing && (
        <ul className="list" aria-live="polite" aria-label={t.testTitle}>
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
    </SettingRow>
  );
}
