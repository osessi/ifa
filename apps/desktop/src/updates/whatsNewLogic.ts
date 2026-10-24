/**
 * « Quoi de neuf »: which release notes to show after an update. The core opens the window once
 * per new version with `?since=<the version seen before>`; the page shows the notes of every
 * version after it, up to the running one, newest first. Pure (no window, no core).
 */

/** `major.minor.patch` (a pre-release or build suffix is ignored for ordering). */
export type Version = readonly [number, number, number];

const VERSION = /^(\d{1,9})\.(\d{1,9})\.(\d{1,9})(?:[-+][0-9A-Za-z.+-]*)?$/;

export function parseVersion(v: unknown): Version | null {
  const m = typeof v === 'string' ? VERSION.exec(v) : null;
  return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null;
}

/** Negative when `a` is older than `b`, 0 when equal, positive when newer. */
export function compareVersions(a: Version, b: Version): number {
  return a[0] - b[0] || a[1] - b[1] || a[2] - b[2];
}

export interface NoteItem {
  icon: string;
  title: string;
  text: string;
}

export interface ReleaseNote {
  version: string;
  items: readonly NoteItem[];
}

/**
 * The notes to show: versions after `since` up to `current`, newest first. Without a readable
 * `since` (the address was edited, say), only the running version's notes.
 */
export function notesSince(notes: readonly ReleaseNote[], since: string | null, current: string): ReleaseNote[] {
  const now = parseVersion(current);
  if (!now) return [];
  const from = parseVersion(since);
  return notes
    .filter((n) => {
      const v = parseVersion(n.version);
      if (!v || compareVersions(v, now) > 0) return false;
      return from ? compareVersions(v, from) > 0 : compareVersions(v, now) === 0;
    })
    .sort((a, b) => compareVersions(parseVersion(b.version)!, parseVersion(a.version)!));
}

/** `since` from the window's address (`?view=whatsnew&since=0.1.0`). */
export function sinceFromSearch(search: string): string | null {
  const v = new URLSearchParams(search).get('since');
  return parseVersion(v) ? v : null;
}
