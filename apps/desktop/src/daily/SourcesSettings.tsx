import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { SourcePolicy } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { KEYS, sourceRows, withSourcePolicy } from './settingsLogic';

const t = fr.prefs.sensitive;
const POLICIES: readonly SourcePolicy[] = ['online', 'local', 'refuse'];
const label = (id: string) => (Object.hasOwn(fr.daily.sources, id) ? fr.daily.sources[id as keyof typeof fr.daily.sources] : id);

/** « Applications sensibles » (onglet Sécurité) : en ligne, local ou refusé, source par source. */
export function SourcesSettings() {
  const [raw, setRaw] = useState<{ policies: unknown; legacy: unknown } | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    void Promise.all([
      invoke<unknown>('settings_get', { key: KEYS.privacy }),
      invoke<unknown>('settings_get', { key: KEYS.privacyLegacy }),
    ]).then(([policies, legacy]) => setRaw({ policies, legacy }), () => setFailed(true));
  }, []);
  if (!raw) return failed ? <p className="note note-error">{fr.prefs.brainUnavailable}</p> : null;

  const choose = (source: string, policy: SourcePolicy) => {
    const next = withSourcePolicy(raw.policies, raw.legacy, source, policy);
    invoke('settings_set', { key: KEYS.privacy, value: next }).then(
      () => {
        setRaw({ ...raw, policies: next });
        setFailed(false);
      },
      () => setFailed(true),
    );
  };

  return (
    <section className="group">
      <h3>{t.title}</h3>
      <p className="hint">{t.hint}</p>
      {sourceRows(raw.policies, raw.legacy).map((r) => (
        <div key={r.source} className="role-row">
          <span className="role-label" id={`policy-${r.source}`}>
            {label(r.source)}
            {r.isDefault && <span className="hint"> · {t.default}</span>}
          </span>
          <span className="segmented" role="group" aria-labelledby={`policy-${r.source}`}>
            {POLICIES.map((p) => (
              <button key={p} type="button" aria-pressed={r.policy === p} onClick={() => r.policy !== p && choose(r.source, p)}>
                {t.policies[p]}
              </button>
            ))}
          </span>
        </div>
      ))}
      {POLICIES.map((p) => (
        <p key={p} className="hint">
          {t.explain[p]}
        </p>
      ))}
      {failed && <p className="note note-error">{fr.prefs.saveFailed}</p>}
      <p className="hint">
        <a href="#denied-apps">{t.otherApps}</a>
      </p>
    </section>
  );
}
