import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../../i18n/fr.json';
import { KEYS } from '../../triggers/triggersStore';
import { RowSwitch, SettingRow, SettingsGroup } from '../../ui/Group';
import { Kbd } from '../../ui/Kbd';
import { StepFrame, type Nav } from '../StepFrame';

const t = fr.setup.triggers;
/** Same default as the core (`voice.ptt_shortcut`). */
const DEFAULT_PTT = 'Alt+Shift+Space';

/**
 * « Comment m'appeler »: the wake word, the two shortcuts (shown; changed in the settings, which
 * register them with macOS) and the taps, on or off.
 */
export function Triggers({ nav, onNext, shortcut, enrolled }: { nav: Nav; onNext: () => void; shortcut: string; enrolled: boolean }) {
  const [ptt, setPtt] = useState(DEFAULT_PTT);
  const [taps, setTaps] = useState<boolean | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    invoke<unknown>('settings_get', { key: 'voice.ptt_shortcut' })
      .then((v) => typeof v === 'string' && v && setPtt(v))
      .catch(() => undefined);
    invoke<unknown>('settings_get', { key: KEYS.tapsEnabled })
      .then((v) => setTaps(v === true))
      .catch(() => setTaps(false));
  }, []);
  const toggleTaps = (on: boolean) =>
    void invoke('setup_set', { key: KEYS.tapsEnabled, value: on }).then(
      () => {
        setTaps(on);
        setFailed(false);
      },
      () => setFailed(true),
    );
  return (
    <StepFrame title={t.title} body={t.body} nav={nav} onNext={onNext}>
      <SettingsGroup footer={failed ? fr.prefs.saveFailed : undefined}>
        <SettingRow id="setup.wake" label={t.wake} hint={t.wakeHint} control={null} />
        <SettingRow id="setup.ptt" label={t.ptt} hint={t.pttHint} control={<Kbd shortcut={ptt} />} />
        <SettingRow id="setup.text" label={t.text} hint={t.textHint} control={<Kbd shortcut={shortcut} />} />
        <SettingRow
          id="setup.taps"
          label={t.taps}
          hint={enrolled ? t.tapsHint : `${t.tapsHint} ${t.tapsNeedVoice}`}
          control={taps !== null && <RowSwitch rowId="setup.taps" checked={taps} onChange={toggleTaps} />}
        />
      </SettingsGroup>
    </StepFrame>
  );
}
