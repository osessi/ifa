import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../../i18n/fr.json';
import { notifySave } from '../../ui/SaveToast';
import { validateFirstName } from '../../daily/settingsLogic';
import { ACCENT_ORB, EYES, ORB_EYES_KEY, ORB_REST_KEY, eyesPref, restPref, toCss, type EyeStyle, type RestPref } from '../../orb/look';
import { OrbFallback } from '../../orb/OrbFallback';
import { ACCENTS, ACCENT_KEY, THEME_KEY, accentPref, applyAccent, applyTheme, themePref, type AccentPref, type ThemePref } from '../../theme/theme';
import { Button } from '../../ui/Button';
import { SettingRow, SettingsGroup } from '../../ui/Group';
import { Segmented } from '../../ui/Segmented';
import { useSetting } from '../useSetting';

const t = fr.settings.general;
const PROFILES = ['auto', 'reactive', 'ultralight'] as const;
const STEP: Record<string, number> = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };

/** A radio group of small visual tiles (accent swatches, orb previews); arrow keys move the choice. */
function TilePicker<T extends string>({
  label,
  options,
  value,
  onChange,
  shape,
}: {
  label: string;
  options: readonly { value: T; label: string; preview: ReactNode }[];
  value: T;
  onChange: (v: T) => void;
  shape: 'swatch' | 'tile';
}) {
  const group = useRef<HTMLDivElement>(null);
  const onKeyDown = (e: KeyboardEvent) => {
    const step = STEP[e.key];
    if (!step) return;
    e.preventDefault();
    const at = options.findIndex((o) => o.value === value);
    const next = (at + step + options.length) % options.length;
    onChange(options[next]!.value);
    group.current?.querySelectorAll<HTMLButtonElement>('[role="radio"]')[next]?.focus();
  };
  return (
    <div ref={group} role="radiogroup" aria-label={label} className="tile-picker" data-shape={shape} onKeyDown={onKeyDown}>
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          role="radio"
          aria-checked={o.value === value}
          aria-label={o.label}
          title={o.label}
          tabIndex={o.value === value ? 0 : -1}
          className="tile"
          onClick={() => onChange(o.value)}
        >
          <span className="tile-preview" aria-hidden="true">
            {o.preview}
          </span>
          {shape === 'tile' && (
            <span className="tile-label" aria-hidden="true">
              {o.label}
            </span>
          )}
        </button>
      ))}
    </div>
  );
}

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

function Appearance() {
  const theme = useSetting<ThemePref>(THEME_KEY, themePref);
  const accent = useSetting<AccentPref>(ACCENT_KEY, accentPref);
  const eyes = useSetting<EyeStyle>(ORB_EYES_KEY, eyesPref);
  const rest = useSetting<RestPref>(ORB_REST_KEY, restPref);
  // This window applies at once; the core's `appearance` event tells every other window.
  const chooseTheme = (v: ThemePref) => void theme.save(v).then(() => applyTheme(v));
  const chooseAccent = (v: AccentPref) => void accent.save(v).then(() => applyAccent(v));
  const failed = theme.failed || accent.failed || eyes.failed || rest.failed;
  return (
    <SettingsGroup title={t.appearance} footer={failed ? fr.prefs.saveFailed : undefined}>
      <SettingRow
        id="general.theme"
        label={t.theme}
        hint={t.themeHint}
        control={
          theme.value && (
            <Segmented label={t.theme} value={theme.value} onChange={chooseTheme} options={(['system', 'light', 'dark'] as const).map((v) => ({ value: v, label: t.themes[v] }))} />
          )
        }
      />
      <SettingRow
        id="general.accent"
        label={t.accent}
        hint={accent.value ? t.accents[accent.value] : undefined}
        control={
          accent.value && (
            <TilePicker
              shape="swatch"
              label={t.accent}
              value={accent.value}
              onChange={chooseAccent}
              options={ACCENTS.map((a) => ({
                value: a,
                label: t.accents[a],
                preview: <span className="swatch" data-accent-swatch={a} style={{ background: toCss(ACCENT_ORB[a][0]) }} />,
              }))}
            />
          )
        }
      />
      <SettingRow id="general.orb_eyes" label={t.eyes} control={null}>
        {eyes.value && (
          <TilePicker
            shape="tile"
            label={t.eyes}
            value={eyes.value}
            onChange={(v) => void eyes.save(v)}
            options={EYES.map((e) => ({ value: e, label: t.eyeStyles[e], preview: <OrbFallback state="sleeping" eyes={e} /> }))}
          />
        )}
      </SettingRow>
      <SettingRow
        id="general.orb_rest"
        label={t.rest}
        hint={t.restHint}
        control={
          rest.value && (
            <Segmented label={t.rest} value={rest.value} onChange={(v) => void rest.save(v)} options={(['breathe', 'still'] as const).map((v) => ({ value: v, label: t.rests[v] }))} />
          )
        }
      />
    </SettingsGroup>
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
