import { describe, expect, it } from 'vitest';
import { DICTATION_TEXT_MAX, methods } from '../src/index';

describe('dictation.polish', () => {
  const p = methods['dictation.polish'].params;
  const ok = { text: 'bonjour Awa', lang: 'fr', app: 'com.apple.mail', style: 'polished', mode: 'polish' } as const;

  it('takes the text, its language, the app, the style and the mode', () => {
    expect(p.safeParse(ok).success).toBe(true);
    expect(p.safeParse({ ...ok, app: null }).success).toBe(true);
    expect(p.safeParse({ ...ok, lang: 'auto' }).success).toBe(true);
    expect(p.safeParse({ ...ok, mode: 'translate', targetLang: 'pt-BR' }).success).toBe(true);
  });

  it('refuses an empty or oversized text, unknown fields and a verbatim style', () => {
    expect(p.safeParse({ ...ok, text: '' }).success).toBe(false);
    expect(p.safeParse({ ...ok, text: 'x'.repeat(DICTATION_TEXT_MAX + 1) }).success).toBe(false);
    expect(p.safeParse({ ...ok, store: true }).success).toBe(false);
    expect(p.safeParse({ ...ok, style: 'verbatim' }).success).toBe(false);
    expect(p.safeParse({ ...ok, mode: 'run' }).success).toBe(false);
    expect(p.safeParse({ ...ok, targetLang: 'français' }).success).toBe(false);
  });

  it('answers a text and whether it is the input as is', () => {
    const r = methods['dictation.polish'].result;
    expect(r.safeParse({ text: 'Bonjour Awa,', fallback: false }).success).toBe(true);
    expect(r.safeParse({ text: 'Bonjour Awa,' }).success).toBe(false);
  });
});
