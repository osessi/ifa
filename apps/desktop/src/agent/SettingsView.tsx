// The denied-apps field, kept here until it moves into `settings/sections/Privacy.tsx`.
import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';

export function DeniedApps() {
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
    <section className="group" id="privacy.denied_apps">
      <h3>{fr.prefs.denied.title}</h3>
      <p className="hint">{fr.prefs.denied.hint}</p>
      {applied === null && <p className="note note-warn">{fr.prefs.denied.unavailable}</p>}
      <textarea rows={6} value={text} spellCheck={false} aria-label={fr.prefs.denied.title} onChange={(e) => setText(e.target.value)} />
      <div className="actions actions-start">
        <button type="button" className="btn btn-primary" onClick={() => void save()}>
          {fr.prefs.save}
        </button>
        {failed && <span className="note-error">{fr.prefs.saveFailed}</span>}
      </div>
      {applied && <p className="hint">{fmt(fr.prefs.denied.applied, { ids: applied.length ? applied.join(', ') : fr.prefs.denied.none })}</p>}
    </section>
  );
}
