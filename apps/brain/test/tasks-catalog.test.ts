import { describe, expect, it } from 'vitest';
import { sensitiveAppSchema } from '@ifa/protocol';
import type { ScreenObservation } from '../src/legba/screen.js';
import { CATALOG, catalogApp, sourceForBundle, sourceOfObservation } from '../src/tasks/catalog.js';
import { legacyPolicyOf, screenLocalOnlySources, sensitiveApps, type PolicyOf } from '../src/tasks/policy.js';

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

  it('search_start_urls_encoded', () => {
    const yt = catalogApp('youtube')!;
    expect(yt.start()).toEqual({ kind: 'url', url: 'https://www.youtube.com/' });
    const search = yt.start('café & thé');
    expect(search).toEqual({ kind: 'url', url: 'https://www.youtube.com/results?search_query=caf%C3%A9%20%26%20th%C3%A9' });
    expect(new URL((search as { url: string }).url).hostname).toBe('www.youtube.com');

    const gmail = catalogApp('gmail')!;
    expect(gmail.start()).toEqual({ kind: 'url', url: 'https://mail.google.com/mail/u/0/#inbox' });
    const g = gmail.start('facture #12 / Awa');
    expect(g).toEqual({ kind: 'url', url: 'https://mail.google.com/mail/u/0/#search/facture%20%2312%20%2F%20Awa' });
    expect(new URL((g as { url: string }).url).hostname).toBe('mail.google.com');
    // A blank query is the plain start.
    expect(gmail.start('   ')).toEqual(gmail.start());

    expect(catalogApp('agenda')!.start('demain')).toEqual({ kind: 'url', url: 'https://calendar.google.com/calendar/r/agenda' });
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

  it('source_from_core_tag_wins', () => {
    expect(sourceOfObservation(obs({ source: 'gmail', app: { bundleId: 'net.whatsapp.WhatsApp', name: 'WhatsApp' } }))).toBe('gmail');
    expect(sourceOfObservation(obs({ source: 'whatsapp', localOnly: true }))).toBe('whatsapp');
  });

  it('source_from_bundle_host_title', () => {
    // Step 4's WhatsApp cases, kept.
    for (const o of [
      obs({ app: { bundleId: 'net.whatsapp.WhatsApp', name: 'WhatsApp' } }),
      obs({ app: { bundleId: 'desktop.WhatsApp.Beta', name: 'Messenger' } }),
      obs({ app: { bundleId: 'com.example.wrapper', name: 'WhatsApp Desktop' } }),
      obs({ url: 'https://web.whatsapp.com/' }),
      obs({ windowTitle: '(3) WhatsApp', url: null }),
      obs({ windowTitle: 'web.whatsapp.com', url: null }),
    ]) {
      expect(sourceOfObservation(o)).toBe('whatsapp');
    }
    expect(sourceOfObservation(obs({ app: { bundleId: 'com.apple.MobileSMS', name: 'Messages' } }))).toBe('messages');
    expect(sourceOfObservation(obs({ url: 'https://mail.google.com/mail/u/0/#inbox' }))).toBe('gmail');
    expect(sourceOfObservation(obs({ url: 'https://m.youtube.com/watch?v=x' }))).toBe('youtube');
    expect(sourceOfObservation(obs({ url: 'https://calendar.google.com/calendar/r' }))).toBe('google_calendar_web');
    expect(sourceOfObservation(obs({ windowTitle: 'Boîte de réception - awa@example.com - Gmail', url: null }))).toBe('gmail');
    // Not a whole word, a look-alike host, or nothing known: no source.
    expect(sourceOfObservation(obs({ windowTitle: 'Notgmailer', url: null }))).toBeNull();
    expect(sourceOfObservation(obs({ url: 'https://youtube.com.example.com/' , windowTitle: null }))).toBeNull();
    expect(sourceOfObservation(obs())).toBeNull();
  });
});

describe('policy port', () => {
  it('legacy_policy_matches_local_only_list', () => {
    let list: readonly string[] = ['whatsapp', 'activity'];
    const policyOf = legacyPolicyOf(() => list);
    expect(policyOf('whatsapp')).toBe('local');
    expect(policyOf('activity')).toBe('local');
    expect(policyOf('gmail')).toBe('online');
    // Read at each call: a changed setting applies at once.
    list = ['gmail'];
    expect(policyOf('whatsapp')).toBe('online');
    expect(policyOf('gmail')).toBe('local');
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
