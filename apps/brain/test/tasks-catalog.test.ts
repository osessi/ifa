import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { describe, expect, it, vi } from 'vitest';
import { sensitiveAppSchema } from '@ifa/protocol';
import type { ScreenObservation } from '../src/legba/screen.js';
import { CATALOG, catalogApp, sourceForBundle, sourcesOfObservation } from '../src/tasks/catalog.js';
import { join } from 'node:path';
import { openDatabase } from '../src/db/open.js';
import { sourceForApp } from '../src/legba/sources.js';
import { loadLocalOnlySources } from '../src/legba/untrusted.js';
import { setSetting } from '../src/settings/store.js';
import { settingsFromDb } from '../src/tools/registry.js';
import { screenLocalOnlySources, sensitiveApps, settingsPolicyOf, strictestSource, type PolicyOf } from '../src/tasks/policy.js';
import { KEY_A, useTempDir } from './helpers.js';

// Expectations below use the macOS app ids and words (picked when the modules load).
vi.hoisted(() => {
  process.env.IFA_TEST_OS ??= 'macos';
});

const tmp = useTempDir();

const obs = (over: Partial<ScreenObservation> = {}): ScreenObservation => ({
  snapshotId: 's1',
  app: { bundleId: 'com.apple.Safari', name: 'Safari' },
  windowTitle: 'Accueil',
  url: 'https://example.com/',
  masked: false,
  source: null,
  localOnly: false,
  image: null,
  ax: [],
  axTruncated: false,
  ...over,
});

describe('catalog', () => {
  it('catalog_alias_resolution', () => {
    const cases: [string, string | null][] = [
      ['Gmail', 'gmail'],
      ['mail', 'gmail'],
      ['  MAILS ', 'gmail'],
      ['whatsapp', 'whatsapp'],
      ['WA', 'whatsapp'],
      ['WhatsApp', 'whatsapp'],
      ['youtube', 'youtube'],
      ['YouTube', 'youtube'],
      ['agenda', 'google_calendar_web'],
      ['Google   Agenda', 'google_calendar_web'],
      ['google calendar', 'google_calendar_web'],
      ['Calendrier', 'google_calendar_web'],
      ['chess.com', null],
      ['', null],
    ];
    for (const [name, id] of cases) expect(catalogApp(name)?.id ?? null, name).toBe(id);
    // Folded accents.
    expect(catalogApp('cOurrièl')?.id).toBe('gmail');
    expect(CATALOG.map((a) => a.source)).toEqual(['gmail', 'whatsapp', 'google_calendar_web', 'youtube']);
  });

  it('start_urls_are_bare_core_starts', () => {
    // Searches are typed on screen: every URL start is a bare page from the core allowlist.
    const core = readFileSync(fileURLToPath(new URL('../../../crates/ifa-screen/src/open.rs', import.meta.url)), 'utf8');
    for (const a of CATALOG) {
      const start = a.start();
      if (start.kind !== 'url') continue;
      expect(core, a.id).toContain(`"${start.url}"`);
      expect(new URL(start.url).search, a.id).toBe('');
    }
    expect(catalogApp('youtube')!.start()).toEqual({ kind: 'url', url: 'https://www.youtube.com/' });
    expect(catalogApp('gmail')!.start()).toEqual({ kind: 'url', url: 'https://mail.google.com/mail/u/0/#inbox' });
    expect(catalogApp('whatsapp')!.start()).toEqual({ kind: 'app', name: 'WhatsApp' });
    expect(CATALOG.filter((a) => a.humanPace).map((a) => a.id)).toEqual(['gmail', 'whatsapp']);
  });

  it('source_for_bundle', () => {
    expect(sourceForBundle('net.whatsapp.WhatsApp')).toBe('whatsapp');
    expect(sourceForBundle('NET.WHATSAPP.WHATSAPP')).toBe('whatsapp');
    expect(sourceForBundle('com.apple.MobileSMS')).toBe('messages');
    expect(sourceForBundle('com.apple.mail')).toBe('mail');
    expect(sourceForBundle('com.apple.Safari')).toBeNull();
  });

  it('sources_from_core_tag_bundle_host_title', () => {
    // Every candidate is kept: the core tag never hides what the bundle or title say.
    expect(sourcesOfObservation(obs({ source: 'gmail', app: { bundleId: 'net.whatsapp.WhatsApp', name: 'WhatsApp' } }))).toEqual(['gmail', 'whatsapp']);
    expect(sourcesOfObservation(obs({ source: 'whatsapp', localOnly: true }))).toEqual(['whatsapp']);
    expect(sourcesOfObservation(obs({ url: 'https://www.youtube.com/', windowTitle: 'WhatsApp' }))).toEqual(['youtube', 'whatsapp']);
    expect(sourcesOfObservation(obs({ app: { bundleId: 'com.example.wrapper', name: 'WhatsApp Desktop' }, windowTitle: 'Gmail', url: null }))).toEqual([
      'gmail',
      'whatsapp',
    ]);
    // Step 4's WhatsApp cases, kept (bundle substring included).
    for (const o of [
      obs({ app: { bundleId: 'net.whatsapp.WhatsApp', name: 'WhatsApp' } }),
      obs({ app: { bundleId: 'desktop.WhatsApp.Beta', name: 'Messenger' } }),
      obs({ app: { bundleId: 'com.whatsappdesktop', name: 'Messenger' } }),
      obs({ app: { bundleId: 'com.example.wrapper', name: 'WhatsApp Desktop' } }),
      obs({ url: 'https://web.whatsapp.com/' }),
      obs({ windowTitle: '(3) WhatsApp', url: null }),
      obs({ windowTitle: 'web.whatsapp.com', url: null }),
      // A one-word name inside the app name, whatever letters touch it (as in step 4).
      obs({ app: { bundleId: 'com.example.wrapper', name: 'WhatsApp聊天' } }),
      obs({ app: { bundleId: 'com.example.wrapper', name: 'ÀWhatsApp' } }),
    ]) {
      expect(sourcesOfObservation(o)).toEqual(['whatsapp']);
    }
    expect(sourcesOfObservation(obs({ app: { bundleId: 'com.apple.MobileSMS', name: 'Messages' } }))).toEqual(['messages']);
    expect(sourcesOfObservation(obs({ url: 'https://mail.google.com/mail/u/0/#inbox' }))).toEqual(['gmail']);
    expect(sourcesOfObservation(obs({ url: 'https://m.youtube.com/watch?v=x' }))).toEqual(['youtube']);
    expect(sourcesOfObservation(obs({ url: 'https://calendar.google.com/calendar/r' }))).toEqual(['google_calendar_web']);
    expect(sourcesOfObservation(obs({ windowTitle: 'Boîte de réception - awa@example.com - Gmail', url: null }))).toEqual(['gmail']);
    // Not a whole word, a look-alike host, or nothing known: no source.
    expect(sourcesOfObservation(obs({ windowTitle: 'Notgmailer', url: null }))).toEqual([]);
    expect(sourcesOfObservation(obs({ url: 'https://youtube.com.example.com/', windowTitle: null }))).toEqual([]);
    expect(sourcesOfObservation(obs())).toEqual([]);
  });

  it('strictest_source', () => {
    const policyOf: PolicyOf = (s) => (s === 'gmail' ? 'refuse' : s === 'whatsapp' ? 'local' : 'online');
    expect(strictestSource(['youtube', 'whatsapp'], policyOf)).toBe('whatsapp');
    expect(strictestSource(['whatsapp', 'gmail', 'youtube'], policyOf)).toBe('gmail');
    expect(strictestSource(['youtube'], policyOf)).toBe('youtube');
    expect(strictestSource([], policyOf)).toBeUndefined();
  });
});

describe('policy port', () => {
  it('policy_follows_privacy_sources', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    const policyOf = settingsPolicyOf(settingsFromDb(db));
    expect(policyOf('whatsapp')).toBe('local');
    expect(policyOf('gmail')).toBe('online');
    // Google Agenda in the browser obeys the calendar choice (the stricter wins).
    setSetting(db, 'privacy.sources', { calendar: 'local', gmail: 'refuse', whatsapp: 'online' });
    expect(policyOf('google_calendar_web')).toBe('local');
    // Read at each call: a changed setting applies at once, and the owner can open WhatsApp up.
    expect(policyOf('gmail')).toBe('refuse');
    expect(policyOf('whatsapp')).toBe('online');
    db.close();
  });

  it('local_only_sources_agree', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    setSetting(db, 'privacy.sources', { calendar: 'local', mail: 'refuse', messages: 'local' });
    const policyOf = settingsPolicyOf(settingsFromDb(db));
    const loaded = loadLocalOnlySources(db).sort();
    expect(screenLocalOnlySources(policyOf, loadLocalOnlySources(db)).sort()).toEqual(loaded);
    expect(loaded).toEqual(expect.arrayContaining(['whatsapp', 'google_calendar_web', 'mail', 'messages']));
    db.close();
  });

  it('source_for_app_is_the_catalog_table', () => {
    const s = { get: () => undefined };
    for (const bundle of ['net.whatsapp.WhatsApp', 'desktop.WhatsApp', 'com.apple.MobileSMS', 'com.apple.mail', 'com.example.notes']) {
      expect(sourceForApp(bundle, s)).toBe(sourceForBundle(bundle));
    }
  });

  it('sensitive_apps_from_policy', () => {
    const policyOf: PolicyOf = (s) => (s === 'whatsapp' ? 'local' : s === 'gmail' ? 'refuse' : 'online');
    const apps = sensitiveApps(policyOf);
    expect(apps.map((a) => [a.source, a.access])).toEqual([
      ['gmail', 'refuse'],
      ['whatsapp', 'local'],
    ]);
    expect(apps[1]).toEqual({
      source: 'whatsapp',
      bundles: ['net.whatsapp.WhatsApp', 'desktop.WhatsApp'],
      hosts: ['web.whatsapp.com'],
      names: ['WhatsApp'],
      access: 'local',
    });
    for (const a of apps) expect(sensitiveAppSchema.safeParse(a).success).toBe(true);
    // Bundle-only sources (Messages, Mail) are sent too.
    const messages = sensitiveApps((s) => (s === 'messages' ? 'local' : 'online'));
    expect(messages).toEqual([{ source: 'messages', bundles: ['com.apple.MobileSMS'], hosts: [], names: [], access: 'local' }]);
    expect(sensitiveApps(() => 'online')).toEqual([]);
  });

  it('screen_local_only_sources', () => {
    const policyOf: PolicyOf = (s) => (s === 'whatsapp' ? 'local' : s === 'mail' ? 'refuse' : 'online');
    expect(screenLocalOnlySources(policyOf, ['activity', 'whatsapp']).sort()).toEqual(['activity', 'mail', 'whatsapp']);
  });
});
