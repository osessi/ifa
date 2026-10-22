import { join } from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { openDatabase } from '../src/db/open.js';
import { readSourcePolicies, sourceForApp, sourcePolicy } from '../src/legba/sources.js';
import { TurnTaint, loadLocalOnlySources } from '../src/legba/untrusted.js';
import { setSetting } from '../src/settings/store.js';
import type { SettingsReader } from '../src/tools/types.js';
import { KEY_A, useTempDir } from './helpers.js';

// Expectations below use the macOS app ids and words (picked when the modules load).
vi.hoisted(() => {
  process.env.IFA_TEST_OS ??= 'macos';
});

const tmp = useTempDir();
const settingsOf = (values: Record<string, unknown> = {}): SettingsReader => ({ get: (key) => values[key] ?? null });

describe('source policy', () => {
  it('defaults_whatsapp_and_activity_local', () => {
    const s = settingsOf();
    expect(sourcePolicy(s, 'whatsapp')).toBe('local');
    expect(sourcePolicy(s, 'activity')).toBe('local');
    expect(sourcePolicy(s, 'calendar')).toBe('online');
    expect(readSourcePolicies(s)).toMatchObject({ whatsapp: 'local', activity: 'local', gmail: 'online', weather: 'online' });
  });

  it('activity_forced_local_whatever_the_setting', () => {
    // Owner decision (step 7): activity never reaches an online model; `refuse` stays stricter.
    expect(sourcePolicy(settingsOf({ 'privacy.sources': { activity: 'online' } }), 'activity')).toBe('local');
    expect(sourcePolicy(settingsOf({ 'privacy.sources': { activity: 'refuse' } }), 'activity')).toBe('refuse');
  });

  it('legacy_local_only_list_migrates', () => {
    const legacy = settingsOf({ 'privacy.local_only_sources': ['files'] });
    expect(sourcePolicy(legacy, 'files')).toBe('local');
    // Stricter of the legacy list and the defaults: WhatsApp and activity stay local.
    expect(sourcePolicy(legacy, 'whatsapp')).toBe('local');
    expect(sourcePolicy(legacy, 'activity')).toBe('local');
    expect(sourcePolicy(legacy, 'gmail')).toBe('online');
    expect(sourcePolicy(settingsOf({ 'privacy.local_only_sources': [] }), 'whatsapp')).toBe('local');
    // The new setting wins over the legacy one.
    const both = settingsOf({ 'privacy.local_only_sources': ['files'], 'privacy.sources': { gmail: 'refuse' } });
    expect(sourcePolicy(both, 'files')).toBe('online');
    expect(sourcePolicy(both, 'gmail')).toBe('refuse');
    expect(sourcePolicy(both, 'whatsapp')).toBe('local');
  });

  it('refuse_counts_as_local_only', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    setSetting(db, 'privacy.sources', { calendar: 'refuse', whatsapp: 'online' });
    // Google Agenda in the browser inherits the calendar's refusal.
    expect(loadLocalOnlySources(db).sort()).toEqual(['activity', 'calendar', 'google_calendar_web']);
    db.close();
  });

  it('child_source_local_only_with_its_parent', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    setSetting(db, 'privacy.sources', { calendar: 'local' });
    const sources = loadLocalOnlySources(db);
    expect(sources).toContain('google_calendar_web');
    // Google Agenda read on screen (step 5) makes the turn local-only, like the native calendar.
    const taint = new TurnTaint(sources);
    taint.absorb({ output: 'untrusted', source: 'screen' }, 'google_calendar_web');
    expect(taint.localOnly).toBe(true);
    setSetting(db, 'privacy.sources', { calendar: 'online' });
    expect(loadLocalOnlySources(db)).not.toContain('google_calendar_web');
    db.close();
  });

  it('unknown_source_is_online', () => {
    expect(sourcePolicy(settingsOf(), 'some_new_source')).toBe('online');
    expect(sourcePolicy(settingsOf(), 'constructor')).toBe('online');
    expect(sourcePolicy(settingsOf({ 'privacy.sources': { some_new_source: 'local' } }), 'some_new_source')).toBe('local');
  });

  it('invalid_policy_value_falls_back_to_default', () => {
    const s = settingsOf({ 'privacy.sources': { whatsapp: 'cloud', 'Bad-Key': 'refuse', gmail: 'refuse' } });
    expect(sourcePolicy(s, 'whatsapp')).toBe('local');
    expect(sourcePolicy(s, 'gmail')).toBe('refuse');
    expect(readSourcePolicies(s)).not.toHaveProperty('Bad-Key');
    // Not a record at all: defaults.
    expect(sourcePolicy(settingsOf({ 'privacy.sources': 'refuse' }), 'activity')).toBe('local');
  });

  it('source_for_app_known_bundles', () => {
    const s = settingsOf();
    expect(sourceForApp('net.whatsapp.WhatsApp', s)).toBe('whatsapp');
    expect(sourceForApp('com.apple.MobileSMS', s)).toBe('messages');
    expect(sourceForApp('com.apple.mail', s)).toBe('mail');
    expect(sourceForApp('com.example.notes', s)).toBeNull();
    expect(sourceForApp('constructor', s)).toBeNull();
  });
});
