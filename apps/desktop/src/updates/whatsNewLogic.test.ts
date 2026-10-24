import { describe, expect, it } from 'vitest';
import { version } from '../../package.json';
import notes from './notes.fr.json';
import { compareVersions, notesSince, parseVersion, sinceFromSearch, type ReleaseNote } from './whatsNewLogic';

const note = (v: string): ReleaseNote => ({ version: v, items: [{ icon: 'check', title: v, text: v }] });
const LIST = ['0.1.0', '0.2.0', '0.2.1', '0.10.0', '1.0.0'].map(note);
const versions = (l: ReleaseNote[]) => l.map((n) => n.version);

describe('what’s new', () => {
  it('compares versions numerically, never as text', () => {
    const v = (s: string) => parseVersion(s)!;
    expect(compareVersions(v('0.10.0'), v('0.9.0'))).toBeGreaterThan(0);
    expect(compareVersions(v('0.2.0'), v('0.2.0'))).toBe(0);
    expect(compareVersions(v('1.0.0'), v('0.99.99'))).toBeGreaterThan(0);
    expect(compareVersions(v('0.2.0'), v('0.2.1'))).toBeLessThan(0);
    expect(parseVersion('1.2.3-beta.1')).toEqual([1, 2, 3]);
    for (const bad of ['', '1.2', 'v1.2.3', '1.2.3.4', '1.2.x', '1.2.3<script>', null, 3]) expect(parseVersion(bad), String(bad)).toBeNull();
  });

  it('shows every version after the one seen, up to the running one, newest first', () => {
    expect(versions(notesSince(LIST, '0.1.0', '0.10.0'))).toEqual(['0.10.0', '0.2.1', '0.2.0']);
    expect(versions(notesSince(LIST, '0.2.1', '0.10.0'))).toEqual(['0.10.0']);
    // Notes of a version newer than the running one never show.
    expect(versions(notesSince(LIST, '0.2.0', '0.2.1'))).toEqual(['0.2.1']);
    // The same version, or nothing new: nothing to show.
    expect(notesSince(LIST, '1.0.0', '1.0.0')).toEqual([]);
    expect(notesSince(LIST, '0.2.0', 'garbage')).toEqual([]);
  });

  it('without a readable « since », only the running version', () => {
    expect(versions(notesSince(LIST, null, '0.2.1'))).toEqual(['0.2.1']);
    expect(sinceFromSearch('?view=whatsnew&since=0.1.0')).toBe('0.1.0');
    expect(sinceFromSearch('?view=whatsnew&since=0.1')).toBeNull();
    expect(sinceFromSearch('?view=whatsnew&since=%3Cb%3E')).toBeNull();
    expect(sinceFromSearch('?view=whatsnew')).toBeNull();
  });

  it('the bundled notes cover the running version, in order, each item complete', () => {
    // A release without its notes would open an empty « Quoi de neuf ».
    expect(notes.some((n) => n.version === version)).toBe(true);
    const seen = new Set<string>();
    for (const n of notes) {
      expect(parseVersion(n.version), n.version).not.toBeNull();
      expect(seen.has(n.version), n.version).toBe(false);
      seen.add(n.version);
      expect(n.items.length).toBeGreaterThan(0);
      for (const i of n.items) {
        expect(i.title.trim().length).toBeGreaterThan(0);
        expect(i.text.trim().length).toBeGreaterThan(0);
      }
    }
  });
});
