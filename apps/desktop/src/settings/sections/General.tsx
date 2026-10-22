import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../../i18n/fr.json';
import { notifySave } from '../../ui/SaveToast';
import { validateFirstName } from '../../daily/settingsLogic';
import { Button } from '../../ui/Button';
import { SettingRow, SettingsGroup } from '../../ui/Group';
import { Segmented } from '../../ui/Segmented';
import { Appearance } from '../Appearance';
import { useSetting } from '../useSetting';

const t = fr.settings.general;
const PROFILES = ['auto', 'reactive', 'ultralight'] as const;

function FirstName() {
  const [text, setText] = useState('');
  const [bad, setBad] = useState(false);
  const [failed, setFailed] = useState(false);
  const saved = useRef('');
  useEffect(() => {
    invoke<unknown>('settings_get', { key: 'user.first_name' })
      .then((v) => {
        saved.current = typeof v === 'string' ? v : '';
        setText(saved.current);
      })
      .catch(() => undefined);
  }, []);
  const commit = () => {
    const name = validateFirstName(text);
    setBad(name === null);
    if (name === null || name === saved.current) return;
    invoke('settings_set', { key: 'user.first_name', value: name || null }).then(
      () => {
        saved.current = name;
        setText(name);
        setFailed(false);
        notifySave('saved');
      },
      () => setFailed(true),
    );
  };
  return (
    <SettingRow
      id="general.first_name"
      label={t.firstName}
      hint={bad ? fr.prefs.daily.firstNameInvalid : failed ? fr.prefs.saveFailed : t.firstNameHint}
      control={
        <input
          type="text"
          className="row-input"
          value={text}
          maxLength={40}
          autoComplete="off"
          spellCheck={false}
          aria-labelledby="general.first_name-label"
          aria-describedby="general.first_name-hint"
          aria-invalid={bad}
          onChange={(e) => setText(e.target.value)}
          onBlur={commit}
          onKeyDown={(e) => e.key === 'Enter' && commit()}
        />
      }
    />
  );
}

function Startup() {
  const [autostart, setAutostart] = useState<boolean | null>(null);
  const profile = useSetting<string>('resources.profile', (v) => (typeof v === 'string' ? v : 'auto'));
  useEffect(() => {
    invoke<unknown>('settings_get', { key: 'app.autostart' })
      .then((v) => setAutostart(v !== false))
      .catch(() => undefined);
  }, []);
  return (
    <SettingsGroup title={t.startup} footer={profile.failed ? fr.prefs.saveFailed : undefined}>
      <SettingRow
        id="general.autostart"
        label={fr.settings.autostart.label}
        control={
          autostart !== null && (
            <button
              type="button"
              role="switch"
              className="ui-switch"
              aria-checked={autostart}
              aria-labelledby="general.autostart-label"
              onClick={() => {
                const next = !autostart;
                void invoke('set_autostart', { enabled: next })
                  .then(() => setAutostart(next))
                  .catch(() => undefined);
              }}
            />
          )
        }
      />
      <SettingRow
        id="general.profile"
        label={t.profile}
        hint={t.profileHint}
        control={
          profile.value && (
            <select value={profile.value} aria-labelledby="general.profile-label" onChange={(e) => void profile.save(e.target.value)}>
              {PROFILES.map((p) => (
                <option key={p} value={p}>
                  {fr.prefs.local.profiles[p]}
                </option>
              ))}
            </select>
          )
        }
      />
    </SettingsGroup>
  );
}

/** « Général »: you, appearance (theme, accent, orb), startup, language, the setup assistant. */
export function General() {
  return (
    <>
      <SettingsGroup title={t.you}>
        <FirstName />
      </SettingsGroup>
      <Appearance />
      <Startup />
      <SettingsGroup>
        <SettingRow id="general.language" label={t.language} hint={t.languageHint} control={<span className="row-value">{t.languageValue}</span>} />
        <SettingRow
          id="general.setup"
          label={t.setup}
          hint={t.setupHint}
          control={
            <Button variant="secondary" onClick={() => void invoke('setup_open').catch(() => undefined)}>
              {t.setupOpen}
            </Button>
          }
        />
      </SettingsGroup>
    </>
  );
}
