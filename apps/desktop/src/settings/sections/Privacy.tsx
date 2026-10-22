import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../../i18n/fr.json';
import { notifySave } from '../../ui/SaveToast';
import { fmt } from '../../i18n/format';
import { SourcesSettings } from '../../daily/SourcesSettings';
import { Button } from '../../ui/Button';
import { ConfirmDialog } from '../../ui/ConfirmDialog';
import { SettingRow, SettingsGroup } from '../../ui/Group';
import { displayText } from '../../graph/text';

const t = fr.settings.privacy;
/** An app name or bundle identifier, as shown. */
const APP_MAX = 120;

/** Apps Ifa never looks at nor touches: the core resolves and keeps the list; removing one asks first. */
function DeniedApps() {
  const [applied, setApplied] = useState<string[] | null | undefined>(undefined);
  const [text, setText] = useState('');
  const [failed, setFailed] = useState(false);
  const [removing, setRemoving] = useState<string | null>(null);
  const d = fr.prefs.denied;
  useEffect(() => {
    invoke<string[] | null>('denied_apps_get')
      .then(setApplied)
      .catch(() => setApplied(null));
  }, []);
  const write = async (entries: string[]) => {
    try {
      setApplied(await invoke<string[]>('denied_apps_set', { entries }));
      setFailed(false);
      notifySave('saved');
    } catch {
      setFailed(true);
    }
  };
  const add = () => {
    const entry = text.trim();
    if (!entry || !applied) return;
    setText('');
    void write([...applied, entry]);
  };
  return (
    <SettingsGroup id="privacy.denied_apps" title={d.title} footer={d.hint}>
      {applied === null && <p className="note note-warn">{d.unavailable}</p>}
      {applied?.length === 0 && <p className="hint">{d.empty}</p>}
      {applied?.map((app, i) => (
        <SettingRow
          key={app}
          id={`privacy.denied_app_${i}`}
          label={displayText(app, APP_MAX)}
          control={
            <Button variant="destructive" onClick={() => setRemoving(app)}>
              {fr.prefs.remove}
            </Button>
          }
        />
      ))}
      {applied && (
        <form
          className="inline-form"
          onSubmit={(e) => {
            e.preventDefault();
            add();
          }}
        >
          <input
            type="text"
            className="grow"
            value={text}
            spellCheck={false}
            autoComplete="off"
            placeholder={d.placeholder}
            aria-label={d.add}
            onChange={(e) => setText(e.target.value)}
          />
          <button type="submit" className="btn" disabled={!text.trim()}>
            {fr.prefs.add}
          </button>
        </form>
      )}
      {failed && <p className="ui-error">{fr.prefs.saveFailed}</p>}
      {removing !== null && applied && (
        <ConfirmDialog
          destructive
          title={fmt(d.removeTitle, { app: displayText(removing, APP_MAX) })}
          body={d.removeBody}
          confirmLabel={fr.prefs.remove}
          onCancel={() => setRemoving(null)}
          onConfirm={() => write(applied.filter((x) => x !== removing)).finally(() => setRemoving(null))}
        />
      )}
    </SettingsGroup>
  );
}

/** The memory lock (step 7): turning it off asks Touch ID in the core; the switch shows what was saved. */
function MemoryLock() {
  const [on, setOn] = useState<boolean | null>(null);
  useEffect(() => {
    invoke<unknown>('settings_get', { key: 'memory.view_requires_unlock' })
      .then((v) => setOn(v !== false))
      .catch(() => setOn(true));
  }, []);
  return (
    <SettingRow
      id="privacy.memory_lock"
      label={fr.memory.settings.lock}
      hint={fr.memory.settings.lockHint}
      control={
        on !== null && (
          <button
            type="button"
            role="switch"
            className="ui-switch"
            aria-checked={on}
            aria-labelledby="privacy.memory_lock-label"
            onClick={() =>
              void invoke('memory_lock_set', { required: !on })
                .then(() => setOn(!on))
                .catch(() => undefined)
            }
          />
        )
      }
    />
  );
}

/**
 * « Confidentialité et sécurité »: sensitive apps, denied apps, the memory lock, Legba's journal,
 * and the promise of the setup's privacy screen.
 */
export function Privacy() {
  return (
    <>
      <SourcesSettings />
      <DeniedApps />
      <SettingsGroup footer={fr.setup.privacy.lines.join(' ')}>
        <MemoryLock />
        <SettingRow
          id="privacy.journal"
          label={fr.memory.tabs.legba}
          hint={t.journalHint}
          control={
            // Opens the memory window on its Legba tab, after the memory unlock.
            <Button variant="secondary" onClick={() => void invoke('memory_open', { tab: 'legba' }).catch(() => undefined)}>
              {t.journalOpen}
            </Button>
          }
        />
      </SettingsGroup>
    </>
  );
}
