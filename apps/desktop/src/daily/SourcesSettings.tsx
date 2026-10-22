import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { SourcePolicy } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { notifySave } from '../ui/SaveToast';
import { SettingsGroup } from '../ui/Group';
import { KEYS, serialUpdater, sourceRows, withSourcePolicy } from './settingsLogic';
import { Button } from '../ui/Button';

const t = fr.prefs.sensitive;
const POLICIES: readonly SourcePolicy[] = ['online', 'local', 'refuse'];
const label = (id: string) => (Object.hasOwn(fr.daily.sources, id) ? fr.daily.sources[id as keyof typeof fr.daily.sources] : id);

/** « Applications sensibles » (onglet Sécurité) : en ligne, local ou refusé, source par source. */
export function SourcesSettings() {
  const [raw, setRaw] = useState<{ policies: unknown; legacy: unknown } | null>(null);
  const [failed, setFailed] = useState(false);
  const update = useRef<ReturnType<typeof serialUpdater<unknown>> | null>(null);
  useEffect(() => {
    void Promise.all([
      invoke<unknown>('settings_get', { key: KEYS.privacy }),
      invoke<unknown>('settings_get', { key: KEYS.privacyLegacy }),
    ]).then(([policies, legacy]) => {
      update.current = serialUpdater<unknown>(policies, (value) => invoke('settings_set', { key: KEYS.privacy, value }));
      setRaw({ policies, legacy });
    }, () => setFailed(true));
  }, []);
  if (!raw) return failed ? <p className="note note-error">{fr.prefs.brainUnavailable}</p> : null;

  // Each save starts from the last saved map, so a quick second click never undoes the first.
  const choose = (source: string, policy: SourcePolicy) => {
    update.current?.((cur) => withSourcePolicy(cur, raw.legacy, source, policy)).then(
      (policies) => {
        setRaw((r) => (r ? { ...r, policies } : r));
        setFailed(false);
        notifySave('saved');
      },
      () => setFailed(true),
    );
  };

  return (
    <SettingsGroup id="privacy.sensitive_apps" title={t.title}>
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
        <Button variant="plain" onClick={() => document.getElementById('privacy.denied_apps')?.scrollIntoView()}>
          {t.otherApps}
        </Button>
      </p>
    </SettingsGroup>
  );
}
