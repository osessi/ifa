import { useEffect, useState, type KeyboardEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../../i18n/fr.json';
import { shortcutFromKey } from '../../agent/modelSettingsLogic';
import { Button } from '../../ui/Button';
import { SettingRow, SettingsGroup } from '../../ui/Group';
import { Kbd } from '../../ui/Kbd';
import { Awaiting } from './Awaiting';

const t = fr.settings.triggers;
const MODIFIERS = ['Shift', 'Control', 'Alt', 'Meta'];

/**
 * A shortcut row: « Modifier », then the next key chord is sent to `command` (the core registers
 * it with macOS before saving it); Escape or leaving the button cancels.
 */
function ShortcutRow({ id, label, hint, settingKey, fallback, command }: { id: string; label: string; hint?: string; settingKey: string; fallback: string; command: string }) {
  const [current, setCurrent] = useState(fallback);
  const [recording, setRecording] = useState(false);
  const [error, setError] = useState(false);
  useEffect(() => {
    invoke<unknown>('settings_get', { key: settingKey })
      .then((v) => typeof v === 'string' && v && setCurrent(v))
      .catch(() => undefined);
  }, [settingKey]);
  const onKeyDown = async (e: KeyboardEvent<HTMLButtonElement>) => {
    if (!recording) return;
    // Tab still moves the focus (and ends the recording on blur): it is never taken as a shortcut.
    if (e.key === 'Tab') return;
    e.preventDefault();
    if (e.key === 'Escape') return setRecording(false);
    if (MODIFIERS.includes(e.key)) return;
    const next = shortcutFromKey(e.nativeEvent);
    setRecording(false);
    if (!next) return setError(true);
    try {
      await invoke(command, { shortcut: next });
      setCurrent(next);
      setError(false);
    } catch {
      setError(true);
    }
  };
  return (
    <SettingRow
      id={id}
      label={label}
      hint={error ? fr.prefs.shortcut.invalid : hint}
      control={
        <span className="row-controls">
          <Kbd shortcut={current} />
          <Button
            variant="secondary"
            aria-pressed={recording}
            aria-describedby={hint || error ? `${id}-label ${id}-hint` : `${id}-label`}
            onClick={() => {
              setError(false);
              setRecording((r) => !r);
            }}
            onKeyDown={(e) => void onKeyDown(e)}
            onBlur={() => setRecording(false)}
          >
            {recording ? fr.prefs.shortcut.recording : fr.prefs.shortcut.record}
          </Button>
        </span>
      }
    />
  );
}

/** « Déclencheurs »: shortcuts (text input, push-to-talk, custom hotkeys), taps, events. */
export function Triggers() {
  return (
    <>
      <SettingsGroup title={t.shortcuts} footer={t.shortcutsHint}>
        <ShortcutRow
          id="triggers.text_shortcut"
          label={fr.prefs.shortcut.title}
          hint={fr.prefs.shortcut.hint}
          settingKey="agent.text_shortcut"
          fallback="CommandOrControl+Shift+Space"
          command="agent_shortcut_set"
        />
        <ShortcutRow
          id="triggers.push_to_talk"
          label={fr.voice.settings.shortcut}
          hint={t.pushToTalkHint}
          settingKey="voice.ptt_shortcut"
          fallback="Alt+Shift+Space"
          command="voice_set_ptt_shortcut"
        />
        {/* STEP 9 PLACEHOLDER: step 9's custom hotkeys (HotkeyList) join this list at its merge. */}
      </SettingsGroup>
      {/* STEP 9 PLACEHOLDERS: TapCalibration and the event triggers replace these at step 9's merge. */}
      <Awaiting id="triggers.taps" title={t.taps} />
      <Awaiting id="triggers.events" title={t.events} />
    </>
  );
}
