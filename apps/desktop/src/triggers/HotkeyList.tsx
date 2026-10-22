import { useState, type KeyboardEvent } from 'react';
import type { HotkeyBinding, TriggerAction } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { shortcutFromKey, shortcutLabel } from '../agent/modelSettingsLogic';
import { ActionPicker } from './TriggerSettings';
import { actionLabel, hotkeyStatusLabel, newRuleId, validateBinding, type HotkeyStatus } from './triggersStore';

const t = fr.triggers.hotkeys;

/** « Raccourcis »: each global shortcut, its action and whether macOS accepted it. */
export function HotkeyList({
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
    <section className="group">
      <h3>{t.title}</h3>
      <p className="hint">{t.hint}</p>
      <ul className="list">
        {bindings.length === 0 && <li className="list-row muted">{t.empty}</li>}
        {bindings.map((b) => {
          const status = statuses[b.id];
          return (
            <li key={b.id} className="list-row">
              <span className="list-main">
                <span>
                  <kbd className="shortcut">{shortcutLabel(b.accelerator)}</kbd> → {actionLabel(b.action)}
                </span>
                {status && <span className={status.ok ? 'hint' : 'note-error'}>{hotkeyStatusLabel(status)}</span>}
              </span>
              <button type="button" className="btn btn-danger" onClick={() => save(bindings.filter((x) => x.id !== b.id))}>
                {fr.prefs.remove}
              </button>
            </li>
          );
        })}
      </ul>
      <div className="inline-form">
        <kbd className="shortcut">{accelerator ? shortcutLabel(accelerator) : t.none}</kbd>
        <button
          type="button"
          className="btn"
          aria-pressed={recording}
          onClick={() => setRecording((r) => !r)}
          onKeyDown={onKeyDown}
          onBlur={() => setRecording(false)}
        >
          {recording ? t.recording : t.record}
        </button>
      </div>
      <ActionPicker value={action} onChange={setAction} />
      <div className="actions actions-start">
        <button type="button" className="btn" onClick={add}>
          {t.add}
        </button>
        {problem && <span className="note-error">{problem}</span>}
      </div>
    </section>
  );
}
