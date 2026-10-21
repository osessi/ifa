import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../i18n/fr.json';
import { readPermissions, requestPermission, type PermissionName, type PermissionStatus } from './screenStore';

const NAMES: readonly PermissionName[] = ['screenRecording', 'accessibility'];

/**
 * The two machine-control permissions. Read on open and when the window regains focus (never
 * polled); a macOS prompt only ever follows a click on « Autoriser ».
 */
export function PermissionsPanel() {
  const [status, setStatus] = useState<PermissionStatus | null>(null);
  // « Autoriser » clicked: macOS shows its prompt once, then only System Settings can grant it.
  const [asked, setAsked] = useState<ReadonlySet<PermissionName>>(new Set());
  useEffect(() => {
    let active = true;
    const refresh = () =>
      void readPermissions(invoke)
        .then((s) => active && setStatus(s))
        .catch(() => undefined);
    refresh();
    window.addEventListener('focus', refresh);
    return () => {
      active = false;
      window.removeEventListener('focus', refresh);
    };
  }, []);
  const allow = (p: PermissionName) => {
    setAsked((a) => new Set(a).add(p));
    void requestPermission(invoke, p)
      .then(() => readPermissions(invoke))
      .then(setStatus)
      .catch(() => undefined);
  };
  return (
    <section className="group" id="screen.permissions">
      <h3>{fr.prefs.screen.permissions.title}</h3>
      <p className="hint">{fr.prefs.screen.permissions.hint}</p>
      {status &&
        NAMES.map((p) => (
          <div key={p} className="key-row">
            <span className="key-name">{fr.prefs.screen.permissions[p]}</span>
            <span className={status[p] === 'granted' ? 'tag' : 'tag tag-warn'}>{fr.prefs.screen.permissions[status[p]]}</span>
            {status[p] === 'denied' &&
              (asked.has(p) ? (
                <button type="button" className="btn" onClick={() => void invoke('screen_open_settings', { p }).catch(() => undefined)}>
                  {fr.prefs.screen.permissions.openSettings}
                </button>
              ) : (
                <button type="button" className="btn btn-primary" onClick={() => allow(p)}>
                  {fr.prefs.screen.permissions.allow}
                </button>
              ))}
          </div>
        ))}
      <p className="hint">{fr.prefs.screen.permissions.restart}</p>
    </section>
  );
}
