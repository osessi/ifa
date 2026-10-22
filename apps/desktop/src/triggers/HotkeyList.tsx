import { useState, type KeyboardEvent } from 'react';
import type { HotkeyBinding, TriggerAction } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { displayText } from '../graph/text';
import { shortcutFromKey, shortcutLabel } from '../agent/modelSettingsLogic';
import { Button } from '../ui/Button';
import { SettingRow } from '../ui/Group';
import { Kbd } from '../ui/Kbd';
import { ActionPicker, RULE_LABEL_MAX } from './TriggerSettings';
import { actionLabel, hotkeyStatusLabel, newRuleId, validateBinding, type HotkeyStatus } from './triggersStore';

const t = fr.triggers.hotkeys;

/** The owner's global shortcuts as rows of « Raccourcis »: each one, its action and whether macOS accepted it; then « Ajouter ». */
export function HotkeyRows({
  bindings,
  statuses,
  save,
}: {
  bindings: HotkeyBinding[];
  statuses: Record<string, HotkeyStatus>;
  save: (next: HotkeyBinding[]) => void;
}) {
  const [accelerator, setAccelerator] = useState<string | null>(null);
  const [recording, setRecording] = useState(false);
  const [action, setAction] = useState<TriggerAction>({ kind: 'builtin', id: 'listen' });
  const [problem, setProblem] = useState<string | null>(null);
  const onKeyDown = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (!recording) return;
    // Tab still moves the focus (and ends the recording on blur): it is never taken as a shortcut.
    if (e.key === 'Tab') return;
    e.preventDefault();
    if (e.key === 'Escape') return setRecording(false);
    if (['Shift', 'Control', 'Alt', 'Meta'].includes(e.key)) return;
    setRecording(false);
    const next = shortcutFromKey(e.nativeEvent);
    setAccelerator(next);
    setProblem(next ? null : t.status.invalid);
  };
  const add = () => {
    if (!accelerator) return setProblem(t.status.invalid);
    const b: HotkeyBinding = { id: newRuleId('key', bindings), accelerator, action };
    const check = validateBinding('hotkey', b, bindings);
    if (check !== 'ok') return setProblem(check === 'full' ? t.full : check === 'duplicate' ? t.status.duplicate : t.status.invalid);
    setProblem(null);
    setAccelerator(null);
    save([...bindings, b]);
  };
  return (
    <>
      {bindings.map((b, i) => (
        <SettingRow
          key={b.id}
          // By position: two rules never share an anchor (search never targets these rows).
          id={`triggers.hotkey_${i}`}
          label={displayText(`${shortcutLabel(b.accelerator)} → ${actionLabel(b.action)}`, RULE_LABEL_MAX)}
          hint={hotkeyStatusLabel(statuses[b.id]) ?? undefined}
          control={
            <Button variant="destructive" onClick={() => save(bindings.filter((x) => x.id !== b.id))}>
              {fr.prefs.remove}
            </Button>
          }
        />
      ))}
      <SettingRow
        id="triggers.hotkeys"
        label={t.add}
        hint={problem ?? t.hint}
        control={
          <span className="row-controls">
            {accelerator ? <Kbd shortcut={accelerator} /> : <span className="row-value">{t.none}</span>}
            <Button
              variant="secondary"
              aria-pressed={recording}
              onClick={() => setRecording((r) => !r)}
              onKeyDown={onKeyDown}
              onBlur={() => setRecording(false)}
            >
              {recording ? t.recording : t.record}
            </Button>
          </span>
        }
      >
        <ActionPicker value={action} onChange={setAction} />
        <div className="actions actions-start">
          <Button variant="secondary" onClick={add}>
            {fr.prefs.add}
          </Button>
        </div>
      </SettingRow>
    </>
  );
}
