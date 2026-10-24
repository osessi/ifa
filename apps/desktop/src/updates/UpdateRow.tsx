import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { Button } from '../ui/Button';
import { SettingRow } from '../ui/Group';

const t = fr.settings.about.updates;

type Failure = keyof typeof t.failed;

/** The core's updater status (`updates.rs`, `updates_status` and the `updates-state` event). */
export type UpdateStatus = { lastCheck: number | null } & (
  | { phase: 'off' | 'idle' | 'checking' | 'upToDate' }
  | { phase: 'available'; version: string }
  | { phase: 'installing'; version: string; percent: number | null }
  | { phase: 'failed'; error: Failure }
);

const PHASES = ['off', 'idle', 'checking', 'upToDate', 'available', 'installing', 'failed'];

/** A status from the core, or `null` when it is not one. */
export function parseUpdateStatus(raw: unknown): UpdateStatus | null {
  if (!raw || typeof raw !== 'object') return null;
  const r = raw as Record<string, unknown>;
  if (!PHASES.includes(r.phase as string)) return null;
  const lastCheck = typeof r.lastCheck === 'number' && Number.isFinite(r.lastCheck) ? r.lastCheck : null;
  const version = typeof r.version === 'string' ? r.version.slice(0, 40) : '';
  switch (r.phase) {
    case 'available':
      return { phase: 'available', version, lastCheck };
    case 'installing': {
      const p = r.percent;
      const percent = typeof p === 'number' && p >= 0 && p <= 100 ? Math.round(p) : null;
      return { phase: 'installing', version, percent, lastCheck };
    }
    case 'failed':
      return { phase: 'failed', error: (r.error as string) in t.failed ? (r.error as Failure) : 'other', lastCheck };
    default:
      return { phase: r.phase as 'off' | 'idle' | 'checking' | 'upToDate', lastCheck };
  }
}

const when = new Intl.DateTimeFormat('fr-FR', { dateStyle: 'medium', timeStyle: 'short' });

/** The row's hint for a status. */
export function updateHint(s: UpdateStatus): string {
  switch (s.phase) {
    case 'off':
      return t.off;
    case 'idle':
    case 'checking':
      return t.idle;
    case 'upToDate':
      return s.lastCheck === null ? t.upToDate : fmt(t.upToDateAt, { when: when.format(s.lastCheck) });
    case 'available':
      return fmt(t.available, { version: s.version });
    case 'installing':
      return s.percent === null ? fmt(t.downloading, { version: s.version }) : fmt(t.downloadingPercent, { version: s.version, percent: s.percent });
    case 'failed':
      return t.failed[s.error];
  }
}

/** « Mises à jour » in « À propos »: the updater's state and the one action it allows. */
export function UpdateRow() {
  const [status, setStatus] = useState<UpdateStatus | null>(null);

  useEffect(() => {
    let live = true;
    const take = (raw: unknown) => {
      const s = parseUpdateStatus(raw);
      if (live && s) setStatus(s);
    };
    void invoke('updates_status').then(take).catch(() => undefined);
    const off = listen<unknown>('updates-state', (e) => take(e.payload));
    return () => {
      live = false;
      void off.then((f) => f()).catch(() => undefined);
    };
  }, []);

  const s = status ?? ({ phase: 'off', lastCheck: null } as const);
  const check = () => void invoke('updates_check').then((r) => setStatus(parseUpdateStatus(r) ?? s)).catch(() => undefined);
  const install = () => void invoke('updates_install').catch(() => undefined);

  let control;
  if (s.phase === 'available') {
    control = (
      <Button variant="primary" onClick={install}>
        {t.install}
      </Button>
    );
  } else if (s.phase === 'installing') {
    control = (
      <Button variant="secondary" disabled>
        {t.installing}
      </Button>
    );
  } else {
    control = (
      <Button variant="secondary" disabled={s.phase === 'off' || s.phase === 'checking'} onClick={check}>
        {s.phase === 'checking' ? t.checking : t.check}
      </Button>
    );
  }
  return <SettingRow id="about.updates" label={t.label} hint={status ? updateHint(s) : undefined} control={control} />;
}
