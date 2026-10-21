/**
 * Untrusted text made safe to show as plain text: control characters removed (tab and line
 * breaks become a space), format characters (bidi overrides and isolates, zero-width, tags),
 * private-use characters, lone surrogates and U+FFFD removed; whitespace collapsed; cut to `max`
 * grapheme clusters, the last one replaced by « … » when cut. Render it as a React text child,
 * never as HTML.
 */
export function displayText(s: string, max: number): string {
  const clean = s
    .replace(/[\t\n\v\f\r\u0085\u2028\u2029]/g, ' ')
    .replace(/[\p{Cc}\p{Cf}\p{Co}\p{Cs}\uFFFD]/gu, '')
    .replace(/\s+/g, ' ')
    .trim();
  const graphemes = Array.from(new Intl.Segmenter(undefined, { granularity: 'grapheme' }).segment(clean), (g) => g.segment);
  return graphemes.length <= max ? clean : `${graphemes.slice(0, Math.max(0, max - 1)).join('')}…`;
}
