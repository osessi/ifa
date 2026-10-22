import fr from '../i18n/fr.json';
import { ACCENT_ORB, EYES, ORB_EYES_KEY, ORB_REST_KEY, eyesPref, restPref, toCss, type EyeStyle, type RestPref } from '../orb/look';
import { Orb } from '../orb/Orb';
import { StatePreview } from '../orb/StatePreview';
import { ACCENTS, ACCENT_KEY, THEME_KEY, accentPref, applyAccent, applyTheme, macAccentName, rgbHex, themePref, useA11y, type AccentPref, type ThemePref } from '../theme/theme';
import { SettingRow, SettingsGroup } from '../ui/Group';
import { Segmented } from '../ui/Segmented';
import { TilePicker } from '../ui/TilePicker';
import { invoke } from '@tauri-apps/api/core';
import { useSetting } from './useSetting';

const t = fr.settings.general;

/** The setup window writes only through `setup_set` (its keys are checked by the core). */
const setupWrite = (key: string, value: unknown) => invoke('setup_set', { key, value });

/** « Couleur de macOS · Graphite »: the accent's name, with the system colour's when it follows macOS. */
export function accentCaption(a: AccentPref, system: readonly [number, number, number] | null): string {
  if (a !== 'system' || !system) return t.accents[a];
  return `${t.accents.system} · ${t.macAccents[macAccentName(system)]}`;
}

/**
 * Theme, accent, orb eyes and rest: the settings' « Apparence » group, and the setup assistant's
 * « Mon regard » step (`variant="setup"`, written through `setup_set`, with a live orb above).
 */
export function Appearance({ variant = 'settings' }: { variant?: 'settings' | 'setup' }) {
  const write = variant === 'setup' ? setupWrite : undefined;
  const theme = useSetting<ThemePref>(THEME_KEY, themePref, write);
  const accent = useSetting<AccentPref>(ACCENT_KEY, accentPref, write);
  const eyes = useSetting<EyeStyle>(ORB_EYES_KEY, eyesPref, write);
  const rest = useSetting<RestPref>(ORB_REST_KEY, restPref, write);
  // This window applies at once; the core's `appearance` event tells every other window.
  const chooseTheme = (v: ThemePref) => void theme.save(v).then(() => applyTheme(v));
  const chooseAccent = (v: AccentPref) => void accent.save(v).then(() => applyAccent(v));
  const failed = theme.failed || accent.failed || eyes.failed || rest.failed;
  // The macOS accent as the core reads it: the « Couleur de macOS » swatch shows it and names it.
  const a11y = useA11y();
  return (
    <SettingsGroup title={variant === 'settings' ? t.appearance : undefined} footer={failed ? fr.prefs.saveFailed : undefined}>
      {variant === 'setup' && eyes.value && rest.value && (
        <div className="appearance-hero">
          <Orb state="sleeping" label={fr.setup.look.orbLabel} eyes={eyes.value} rest={rest.value} decorative pauseUnseen />
        </div>
      )}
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
        hint={accent.value ? accentCaption(accent.value, a11y.accent ?? null) : undefined}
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
                preview: (
                  <span
                    className="swatch"
                    data-accent-swatch={a}
                    style={{ background: a === 'system' && a11y.accent ? rgbHex(a11y.accent) : toCss(ACCENT_ORB[a][0]) }}
                  />
                ),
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
            options={EYES.map((e) => ({ value: e, label: t.eyeStyles[e], preview: <Orb state="sleeping" label={t.eyeStyles[e]} eyes={e} rest="still" decorative pauseUnseen /> }))}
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
      {variant === 'settings' && (
        <SettingRow id="general.orb_states" label={t.states} hint={t.statesHint} control={null}>
          {eyes.value && rest.value && <StatePreview eyes={eyes.value} rest={rest.value} />}
        </SettingRow>
      )}
    </SettingsGroup>
  );
}

