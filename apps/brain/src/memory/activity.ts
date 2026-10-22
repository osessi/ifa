import type { ActivitySession } from '@ifa/protocol';
import type { Db } from '../db/open.js';
import { loadPolicy } from '../legba/policy.js';
import { appIdKey, currentOs, type Os } from '../platform.js';
import { settingsFromDb } from '../tools/registry.js';
import { cleanText } from './normalize.js';
import { readMemorySettings } from './settings.js';

const MAX_FUTURE_MS = 60_000;
const MIN_SESSION_MS = 5_000;
const MAX_SESSION_MS = 12 * 3_600_000;
const MERGE_GAP_MS = 10_000;
const DAY_MS = 86_400_000;

/**
 * Never tracked, whatever the settings say: the core's floor (`ALWAYS_DENIED_BUNDLES` and
 * `ALWAYS_PRIVATE_BROWSER_BUNDLES` in `crates/ifa-screen/src/privacy.rs`; a test keeps them equal).
 */
export const ACTIVITY_FLOOR_BUNDLES: readonly string[] = [
  'com.1password.1password',
  'com.agilebits.onepassword7',
  'com.bitwarden.desktop',
  'com.apple.keychainaccess',
  'com.apple.passwords',
  'com.lastpass.lastpass',
  'org.keepassxc.keepassxc',
  'com.dashlane',
  'me.proton.pass',
  'in.sinew.enpass-desktop',
  'com.nordsec.nordpass',
  'org.torproject.torbrowser',
  'net.mullvad.mullvadbrowser',
];

/**
 * The floor on each OS, as the core normalizes app ids (`normalize_app_id`: `.exe` names and package families on
 * Windows, desktop ids on Linux): `always_denied_apps` and `always_private_browsers` of
 * `crates/ifa-screen/src/oslists.rs` (a test keeps them equal). macOS is `ACTIVITY_FLOOR_BUNDLES`.
 */
const ACTIVITY_FLOOR: Record<Os, readonly string[]> = {
  macos: ACTIVITY_FLOOR_BUNDLES,
  windows: [
    '1password.exe',
    'bitwarden.exe',
    'keepassxc.exe',
    'keepass.exe',
    'dashlane.exe',
    'enpass.exe',
    'nordpass.exe',
    'proton pass.exe',
    'keeperpasswordmanager.exe',
    'roboform.exe',
    'lastpass.exe',
    'credentialuibroker.exe',
    'consent.exe',
    'logonui.exe',
    'lockapp.exe',
    'tor.exe',
    'mullvadbrowser.exe',
  ],
  linux: [
    'com.bitwarden.desktop',
    'bitwarden',
    'org.keepassxc.keepassxc',
    'keepassxc',
    '1password',
    'me.proton.pass',
    'enpass',
    'nordpass',
    'org.gnome.world.secrets',
    'org.gnome.seahorse.application',
    'org.kde.kwalletmanager5',
    'org.kde.kwalletmanager',
    'polkit-gnome-authentication-agent-1',
    'org.kde.polkit-kde-authentication-agent-1',
    'polkit-kde-authentication-agent-1',
    'lxpolkit',
    'lxqt-policykit-agent',
    'polkit-mate-authentication-agent-1',
    'mate-polkit',
    'xfce-polkit',
    'gcr-prompter',
    'org.gnome.keyring.systemprompter',
    'pinentry-gnome3',
    'pinentry-gtk-2',
    'pinentry-gtk',
    'pinentry-qt',
    'pinentry-qt5',
    'pinentry-fltk',
    'ksshaskpass',
    'org.kde.ksshaskpass',
    'ssh-askpass',
    'kwalletd5',
    'kwalletd6',
    'org.kde.kwalletd5',
    'org.kde.kwalletd6',
    'torbrowser',
    'org.torproject.torbrowser-launcher',
    'com.github.micahflee.torbrowser-launcher',
    'mullvad-browser',
    'net.mullvad.mullvadbrowser',
  ],
};

export const activityFloorFor = (os: Os): readonly string[] => ACTIVITY_FLOOR[os];

/** `bundleId` is never tracked on `os`, whatever the settings say. */
export const activityFloorCovers = (os: Os, bundleId: string): boolean => ACTIVITY_FLOOR[os].some((e) => covers(e, bundleId, os));

/** `bundleId` is `entry` or one of its helpers and variants (`entry.…`), compared as `appIdKey`. */
const covers = (entry: string, bundleId: string, os: Os = currentOs()) => {
  const e = appIdKey(os, entry);
  const b = appIdKey(os, bundleId);
  return e !== '' && (b === e || b.startsWith(`${e}.`));
};

export interface ScreenTime {
  totalMinutes: number;
  apps: { app: string; bundleId: string; minutes: number }[];
}

/**
 * Stores closed foreground sessions from the core (activity is local-only data, source `activity`).
 * A session continuing the previous row (same app and title, gap ≤ 10 s) extends it, as long as
 * the row stays within 12 h (so screen time can bound its scan).
 * Returns the number of rows written (inserted or extended).
 */
export function recordSessions(db: Db, sessions: ActivitySession[], now: number): number {
  const settings = readMemorySettings(settingsFromDb(db));
  if (!settings.activityEnabled) return 0;
  // Backstop: the core already drops the floor and Legba's denied apps.
  const never = [...activityFloorFor(currentOs()), ...loadPolicy(db).deniedApps];
  const oldest = now - settings.activityRetentionDays * DAY_MS;
  const kept = sessions
    .filter(
      (s) =>
        s.end <= now + MAX_FUTURE_MS &&
        s.end >= oldest &&
        s.end - s.start >= MIN_SESSION_MS &&
        s.end - s.start <= MAX_SESSION_MS &&
        !never.some((entry) => covers(entry, s.bundleId)),
    )
    .map((s) => ({
      app: cleanText(s.app, 128),
      bundleId: cleanText(s.bundleId, 255),
      title: (s.title && cleanText(s.title, 300)) || null,
      start: s.start,
      end: s.end,
    }))
    .filter((s) => s.app)
    .sort((a, b) => a.start - b.start);
  if (kept.length === 0) return 0;

  const last = db.raw.prepare(
    'SELECT id, app, bundle_id AS bundleId, title, started_at AS start, ended_at AS end FROM activity ORDER BY started_at DESC, id DESC LIMIT 1',
  );
  const extend = db.raw.prepare('UPDATE activity SET ended_at = max(ended_at, ?) WHERE id = ?');
  const insert = db.raw.prepare('INSERT INTO activity (app, bundle_id, title, started_at, ended_at) VALUES (?, ?, ?, ?, ?)');
  return db.raw.transaction(() => {
    const written = new Set<number | bigint>();
    for (const s of kept) {
      const prev = last.get() as { id: number; app: string; bundleId: string; title: string | null; start: number; end: number } | undefined;
      const continues =
        prev &&
        prev.app === s.app &&
        prev.bundleId === s.bundleId &&
        prev.title === s.title &&
        s.start >= prev.start &&
        s.start - prev.end <= MERGE_GAP_MS &&
        s.end - prev.start <= MAX_SESSION_MS;
      if (continues) {
        extend.run(s.end, prev.id);
        written.add(prev.id);
      } else {
        written.add(insert.run(s.app, s.bundleId, s.title, s.start, s.end).lastInsertRowid);
      }
    }
    return written.size;
  })();
}

/** Time per app inside `[from, to)` (sessions clipped to the range), longest first, top `limit`; the total covers every app. */
export function screenTime(db: Db, range: { from: number; to: number }, limit = 10): ScreenTime {
  const rows = appTimes(db, range);
  const minutes = (ms: number) => Math.round(ms / 60_000);
  return {
    totalMinutes: minutes(rows.reduce((t, r) => t + r.ms, 0)),
    apps: rows.slice(0, limit).map((r) => ({ app: r.app, bundleId: r.bundleId, minutes: minutes(r.ms) })),
  };
}

/**
 * Screen time of one app: exact name or bundle id (case-insensitive), else every app whose name
 * contains `query`.
 */
export function appScreenTime(db: Db, range: { from: number; to: number }, query: string): ScreenTime {
  const rows = appTimes(db, range);
  const q = query.trim().toLowerCase();
  const exact = rows.filter((r) => r.app.toLowerCase() === q || r.bundleId.toLowerCase() === q);
  const hits = exact.length > 0 ? exact : rows.filter((r) => r.app.toLowerCase().includes(q));
  const minutes = (ms: number) => Math.round(ms / 60_000);
  return {
    totalMinutes: minutes(hits.reduce((t, r) => t + r.ms, 0)),
    apps: hits.map((r) => ({ app: r.app, bundleId: r.bundleId, minutes: minutes(r.ms) })),
  };
}

function appTimes(db: Db, range: { from: number; to: number }): { app: string; bundleId: string; ms: number }[] {
  return db.raw
    .prepare(
      `SELECT app, bundle_id AS bundleId, sum(min(ended_at, :to) - max(started_at, :from)) AS ms
       FROM activity WHERE started_at < :to AND started_at >= :from - ${MAX_SESSION_MS} AND ended_at > :from
       GROUP BY app, bundle_id ORDER BY ms DESC, app`,
    )
    .all(range) as { app: string; bundleId: string; ms: number }[];
}
