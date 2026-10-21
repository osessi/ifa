import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { clampSteps, parseDeniedHosts, STEPS_MAX, STEPS_MIN } from './screenStore';

const MAX_STEPS_KEY = 'screen.max_steps';
const STEPS_DEFAULT = 25;

/** Sites Ifa never looks at nor touches (kept by the core), and the apps always excluded. */
export function DeniedSites() {
  const [applied, setApplied] = useState<string[] | null | undefined>(undefined);
  const [text, setText] = useState('');
  const [invalid, setInvalid] = useState<string[]>([]);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    invoke<string[] | null>('denied_sites_get')
      .then((hosts) => {
        setApplied(hosts);
        setText((hosts ?? []).join('\n'));
      })
      .catch(() => setApplied(null));
  }, []);
  const save = async () => {
    const parsed = parseDeniedHosts(text);
    setInvalid(parsed.invalid);
    if (parsed.invalid.length) return;
    try {
      const hosts = await invoke<string[]>('denied_sites_set', { hosts: parsed.hosts });
      setApplied(hosts);
      setText(hosts.join('\n'));
      setFailed(false);
    } catch {
      setFailed(true);
    }
  };
  return (
    <section className="group" id="screen.sites">
      <h3>{fr.prefs.screen.sites.title}</h3>
      <p className="hint">{fr.prefs.screen.sites.hint}</p>
      {applied === null && <p className="note note-warn">{fr.prefs.screen.sites.unavailable}</p>}
      <textarea rows={5} value={text} spellCheck={false} aria-label={fr.prefs.screen.sites.title} onChange={(e) => setText(e.target.value)} />
      {invalid.length > 0 && <p className="note note-error">{fmt(fr.prefs.screen.sites.invalid, { hosts: invalid.join(', ') })}</p>}
      <div className="actions actions-start">
        <button type="button" className="btn btn-primary" onClick={() => void save()}>
          {fr.prefs.save}
        </button>
        {failed && <span className="note-error">{fr.prefs.saveFailed}</span>}
      </div>
      {applied && (
        <p className="hint">{fmt(fr.prefs.screen.sites.applied, { hosts: applied.length ? applied.join(', ') : fr.prefs.screen.sites.none })}</p>
      )}
      <p className="hint">{fr.prefs.screen.always}</p>
    </section>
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
      .then(() => setFailed(false))
      .catch(() => setFailed(true));
  };
  return (
    <section className="group" id="screen.max_steps">
      <h3>{fr.prefs.screen.steps.title}</h3>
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
    </section>
  );
}
