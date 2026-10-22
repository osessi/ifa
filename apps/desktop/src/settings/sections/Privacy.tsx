import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../../i18n/fr.json';
import { fmt } from '../../i18n/format';
import { SourcesSettings } from '../../daily/SourcesSettings';
import { Button } from '../../ui/Button';
import { SettingRow, SettingsGroup } from '../../ui/Group';

const t = fr.settings.privacy;

/** Apps Ifa never looks at nor touches: the core resolves and keeps the list. */
function DeniedApps() {
  const [applied, setApplied] = useState<string[] | null | undefined>(undefined);
  const [text, setText] = useState('');
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    invoke<string[] | null>('denied_apps_get')
      .then((ids) => {
        setApplied(ids);
        setText((ids ?? []).join('\n'));
      })
      .catch(() => setApplied(null));
  }, []);
  const save = async () => {
    const entries = text
      .split('\n')
      .map((l) => l.trim())
      .filter(Boolean);
    try {
      const ids = await invoke<string[]>('denied_apps_set', { entries });
      setApplied(ids);
      setText(ids.join('\n'));
      setFailed(false);
    } catch {
      setFailed(true);
    }
  };
  return (
    <SettingsGroup id="privacy.denied_apps" title={fr.prefs.denied.title}>
      <p className="hint">{fr.prefs.denied.hint}</p>
      {applied === null && <p className="note note-warn">{fr.prefs.denied.unavailable}</p>}
      <textarea rows={5} value={text} spellCheck={false} aria-label={fr.prefs.denied.title} onChange={(e) => setText(e.target.value)} />
      <div className="actions actions-start">
        <Button variant="primary" onClick={() => void save()}>
          {fr.prefs.save}
        </Button>
        {failed && <span className="note-error">{fr.prefs.saveFailed}</span>}
      </div>
      {applied && <p className="hint">{fmt(fr.prefs.denied.applied, { ids: applied.length ? applied.join(', ') : fr.prefs.denied.none })}</p>}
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
