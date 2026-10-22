import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../i18n/fr.json';
import { notifySave } from '../ui/SaveToast';
import { Button } from '../ui/Button';
import { ConfirmDialog } from '../ui/ConfirmDialog';
import { SettingRow, SettingsGroup } from '../ui/Group';
import { fmt } from '../i18n/format';
import { displayText } from '../graph/text';
import { clampSteps, parseDeniedHosts, STEPS_MAX, STEPS_MIN } from './screenStore';

const MAX_STEPS_KEY = 'screen.max_steps';
/** Longest DNS name. */
const HOST_MAX = 253;
const STEPS_DEFAULT = 25;

/** Sites Ifa never looks at nor touches (kept by the core), and the apps always excluded. */
export function DeniedSites() {
  const [applied, setApplied] = useState<string[] | null | undefined>(undefined);
  const [text, setText] = useState('');
  const [invalid, setInvalid] = useState<string[]>([]);
  const [failed, setFailed] = useState(false);
  const [removing, setRemoving] = useState<string | null>(null);
  useEffect(() => {
    invoke<string[] | null>('denied_sites_get')
      .then(setApplied)
      .catch(() => setApplied(null));
  }, []);
  const write = async (hosts: string[]) => {
    try {
      setApplied(await invoke<string[]>('denied_sites_set', { hosts }));
      setFailed(false);
      notifySave('saved');
    } catch {
      setFailed(true);
    }
  };
  const add = () => {
    const parsed = parseDeniedHosts(text);
    setInvalid(parsed.invalid);
    if (parsed.invalid.length || !parsed.hosts.length || !applied) return;
    setText('');
    void write([...new Set([...applied, ...parsed.hosts])]);
  };
  const t = fr.prefs.screen.sites;
  return (
    <SettingsGroup id="screen.sites" title={t.title} footer={fr.prefs.screen.always}>
      {applied === null && <p className="note note-warn">{t.unavailable}</p>}
      {applied?.length === 0 && <p className="hint">{t.empty}</p>}
      {applied?.map((host, i) => (
        <SettingRow
          key={host}
          // By position: two hosts never share an anchor (search never targets these rows).
          id={`screen.site_${i}`}
          label={displayText(host, HOST_MAX)}
          control={
            <Button variant="destructive" onClick={() => setRemoving(host)}>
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
            placeholder={t.placeholder}
            aria-label={t.add}
            aria-invalid={invalid.length > 0}
            onChange={(e) => setText(e.target.value)}
          />
          <button type="submit" className="btn" disabled={!text.trim()}>
            {fr.prefs.add}
          </button>
        </form>
      )}
      {(invalid.length > 0 || failed) && (
        <p className="ui-error">{invalid.length > 0 ? fmt(t.invalid, { hosts: invalid.join(', ') }) : fr.prefs.saveFailed}</p>
      )}
      {applied && <p className="hint">{t.addHint}</p>}
      {removing !== null && applied && (
        <ConfirmDialog
          destructive
          title={fmt(t.removeTitle, { host: displayText(removing, HOST_MAX) })}
          body={t.removeBody}
          confirmLabel={fr.prefs.remove}
          onCancel={() => setRemoving(null)}
          onConfirm={() => write(applied.filter((h) => h !== removing)).finally(() => setRemoving(null))}
        />
      )}
    </SettingsGroup>
  );
}

/** Maximum number of actions per screen task (the brain clamps it to 5..60 too). */
export function MaxSteps() {
  const [steps, setSteps] = useState(String(STEPS_DEFAULT));
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    invoke<unknown>('settings_get', { key: MAX_STEPS_KEY })
      .then((v) => typeof v === 'number' && Number.isInteger(v) && setSteps(String(v)))
      .catch(() => undefined);
  }, []);
  // Clamped and saved only when committed (blur or Enter), never on each keystroke.
  const commit = () => {
    const v = clampSteps(steps);
    if (v === null) return;
    setSteps(String(v));
    void invoke('settings_set', { key: MAX_STEPS_KEY, value: v })
      .then(() => {
        setFailed(false);
        notifySave('saved');
      })
      .catch(() => setFailed(true));
  };
  return (
    <SettingsGroup id="screen.max_steps" title={fr.prefs.screen.steps.title}>
      <p className="hint">{fr.prefs.screen.steps.hint}</p>
      <div className="inline-form">
        <input
          type="number"
          className="short"
          min={STEPS_MIN}
          max={STEPS_MAX}
          step={1}
          value={steps}
          aria-label={fr.prefs.screen.steps.title}
          onChange={(e) => setSteps(e.target.value)}
          onBlur={commit}
          onKeyDown={(e) => e.key === 'Enter' && commit()}
        />
        {failed && <span className="note-error">{fr.prefs.saveFailed}</span>}
      </div>
    </SettingsGroup>
  );
}
