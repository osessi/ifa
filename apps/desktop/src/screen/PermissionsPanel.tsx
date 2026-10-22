import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../i18n/fr.json';
import { SettingsGroup } from '../ui/Group';
import { Badge } from '../ui/Badge';
import { Button } from '../ui/Button';
import { Icon, type IconName } from '../ui/Icon';
import { readPermissions, requestPermission, type PermissionName, type PermissionState, type PermissionStatus } from './screenStore';
import './permissions.css';

const NAMES: readonly PermissionName[] = ['screenRecording', 'accessibility'];

/**
 * « Redémarrer Ifa » (an owner click): the core quits cleanly and starts again; from the settings,
 * they open again at `reopen` (the setup resumes at its own step).
 */
export const relaunch = (reopen?: string) => void invoke('app_relaunch', reopen ? { reopen } : {}).catch(() => undefined);

interface CardProps {
  icon: IconName;
  title: string;
  why?: string;
  state: PermissionState;
  /** « Autoriser » was clicked: macOS asks only once, then only System Settings can grant it. */
  asked: boolean;
  /** The click-only request; absent when this permission is never asked from here. */
  onAllow?: () => void;
  onOpenSettings: () => void;
  /** Screen Recording: macOS applies the grant to a new process only; Ifa offers its own restart. */
  onRelaunch?: () => void;
  note?: string;
  /** A badge naming the permission essential (the setup's screen-control cards). */
  essential?: string;
}

/** One permission: what it is for, its state, and the one button that applies (settings, setup). */
export function PermissionCard({ icon, title, why, state, asked, onAllow, onOpenSettings, onRelaunch, note, essential }: CardProps) {
  const t = fr.prefs.screen.permissions;
  return (
    <div className="perm-card" data-essential={essential ? '' : undefined}>
      <span className="perm-icon">
        <Icon name={icon} size={20} />
      </span>
      <div className="perm-text">
        <span className="perm-title">
          {title} {essential && <Badge tone="accent">{essential}</Badge>} <Badge tone={state === 'granted' ? 'ok' : 'warn'}>{t[state]}</Badge>
        </span>
        {why && <span className="ui-hint">{why}</span>}
        {note && <span className="ui-hint">{note}</span>}
      </div>
      {state === 'denied' &&
        (onAllow && !asked ? (
          <Button variant="primary" onClick={onAllow}>
            {t.allow}
          </Button>
        ) : (
          <span className="perm-actions">
            <Button variant="secondary" onClick={onOpenSettings}>
              {t.openSettings}
            </Button>
            {onRelaunch && (
              <Button variant="primary" onClick={onRelaunch}>
                {t.relaunch}
              </Button>
            )}
          </span>
        ))}
    </div>
  );
}

/**
 * The two machine-control permissions. Read on open and when the window regains focus (never
 * polled); a macOS prompt only ever follows a click on « Autoriser ».
 */
export function PermissionsPanel() {
  const [status, setStatus] = useState<PermissionStatus | null>(null);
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
    <SettingsGroup id="screen.permissions" title={fr.prefs.screen.permissions.title}>
      <p className="hint">{fr.prefs.screen.permissions.hint}</p>
      {status &&
        NAMES.map((p) => (
          <PermissionCard
            key={p}
            icon={p === 'screenRecording' ? 'monitor' : 'pointer'}
            title={fr.prefs.screen.permissions[p]}
            state={status[p]}
            asked={asked.has(p)}
            onAllow={() => allow(p)}
            onOpenSettings={() => void invoke('screen_open_settings', { p }).catch(() => undefined)}
            onRelaunch={p === 'screenRecording' ? () => relaunch('screen.permissions') : undefined}
          />
        ))}
      <p className="hint">{fr.prefs.screen.permissions.restart}</p>
    </SettingsGroup>
  );
}
