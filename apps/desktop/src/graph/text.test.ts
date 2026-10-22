import { describe, expect, it } from 'vitest';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { displayText } from './text';

describe('displayText', () => {
  it('display_text_strips_bidi_and_zero_width', () => {
    expect(displayText('A\u202Egnp.exe', 100)).toBe('Agnp.exe');
    expect(displayText('Jean\u200B-\u200DClaude', 100)).toBe('Jean-Claude');
    expect(displayText('x\u2066y\u2069', 100)).toBe('xy');
    expect(displayText('a\u{E0041}\u{E007F}b', 100)).toBe('ab');
    expect(displayText('\uFEFFa\u061Cb\u2060c\uE000d\uFFFDe', 100)).toBe('abcde');
    expect(displayText('lone\uD800high and \uDC00low', 100)).toBe('lonehigh and low');
    expect(displayText('  one\ttwo\n\nthree\u0007  ', 100)).toBe('one two three');
  });

  it('display_text_keeps_markup_inert', () => {
    const s = '<img src=x onerror=alert(1)>';
    expect(displayText(s, 200)).toBe(s);
    const html = renderToStaticMarkup(createElement('span', { className: 'plain', dir: 'auto' }, displayText(s, 200)));
    expect(html).toContain('&lt;img');
    expect(html).not.toContain('<img');
  });

  it('display_text_truncates_graphemes', () => {
    const family = '\u{1F468}\u200D\u{1F469}\u200D\u{1F467}';
    expect(displayText(family + 'abc', 2)).toBe(family + 'a…');
    expect(displayText(family, 1)).toBe(family);
    const long = displayText('x'.repeat(10_000), 48);
    expect(long).toBe('x'.repeat(48) + '…');
  });

  it('display_text_keeps_french_and_rtl_letters', () => {
    for (const s of ["Côte-d'Ivoire", 'Ɔ̀gbɔ́n', 'مرحبا بالعالم']) expect(displayText(s, 100)).toBe(s);
  });
});
