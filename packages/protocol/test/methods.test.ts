import { describe, expect, it } from 'vitest';
import { MAX_UTTERANCE_CHARS, brainNotifications, methods, notifications } from '../src/index';

describe('methods', () => {
  it('brain_init_requires_64_hex_key', () => {
    const p = methods['brain.init'].params;
    expect(p.safeParse({ dbPath: 'x', dbKeyHex: 'abc' }).success).toBe(false);
    expect(p.safeParse({ dbPath: 'x', dbKeyHex: 'a'.repeat(64) }).success).toBe(true);
    expect(p.safeParse({ dbPath: 'x', dbKeyHex: 'g'.repeat(64) }).success).toBe(false);
  });

  it('system.ping and audit.verify accept no params', () => {
    for (const m of ['system.ping', 'audit.verify'] as const) {
      expect(methods[m].params.safeParse(undefined).success).toBe(true);
      expect(methods[m].params.safeParse({}).success).toBe(true);
    }
  });

  it('validates results', () => {
    expect(methods['system.ping'].result.safeParse({ pong: true, version: '1' }).success).toBe(true);
    expect(methods['system.ping'].result.safeParse({ pong: false, version: '1' }).success).toBe(false);
    expect(methods['audit.verify'].result.safeParse({ ok: false, brokenAt: 3 }).success).toBe(true);
    expect(methods['audit.verify'].result.safeParse({ ok: true, brokenAt: null }).success).toBe(true);
    expect(methods['settings.get'].result.safeParse({ value: null }).success).toBe(true);
    expect(methods['settings.set'].params.safeParse({ key: 'k', value: { a: 1 } }).success).toBe(true);
    expect(methods['settings.get'].params.safeParse({}).success).toBe(false);
  });

  it('voice.utterance takes text, lang and a millisecond timestamp, nothing else', () => {
    const p = methods['voice.utterance'].params;
    expect(p.safeParse({ text: 'quelle heure est-il ?', lang: 'fr', at: 1 }).success).toBe(true);
    expect(p.safeParse({ text: 'x', lang: 'fr', at: 1.5 }).success).toBe(false);
    expect(p.safeParse({ text: 'x', lang: '', at: 1 }).success).toBe(false);
    expect(p.safeParse({ text: 'x'.repeat(MAX_UTTERANCE_CHARS + 1), lang: 'fr', at: 1 }).success).toBe(false);
    expect(p.safeParse({ text: 'x', lang: 'fr', at: 1, score: 0.9 }).success).toBe(false);
  });

  it('voice.reply carries only the text to speak', () => {
    const p = brainNotifications['voice.reply'].params;
    expect(p.safeParse({ text: 'Tu as dit : bonjour' }).success).toBe(true);
    expect(p.safeParse({}).success).toBe(false);
    expect(p.safeParse({ text: 1 }).success).toBe(false);
  });

  it('orb.chip carries a short plain text only', () => {
    const p = brainNotifications['orb.chip'].params;
    expect(p.safeParse({ text: 'Mémorisé' }).success).toBe(true);
    expect(p.safeParse({ text: '' }).success).toBe(false);
    expect(p.safeParse({ text: 'x'.repeat(81) }).success).toBe(false);
    expect(p.safeParse({ text: 'Mémorisé', icon: 'x' }).success).toBe(false);
  });

  it('files.dropped carries 1 to 20 paths and where they were dropped', () => {
    const p = notifications['files.dropped'].params;
    expect(p.safeParse({ paths: ['/Users/awa/devis.pdf'], via: 'orb' }).success).toBe(true);
    expect(p.safeParse({ paths: [], via: 'band' }).success).toBe(false);
    expect(p.safeParse({ paths: Array(21).fill('/a'), via: 'band' }).success).toBe(false);
    expect(p.safeParse({ paths: ['/a'], via: 'dock' }).success).toBe(false);
    expect(p.safeParse({ paths: ['/a'], via: 'orb', content: 'x' }).success).toBe(false);
  });
});
