/** Default lengths (grapheme clusters) of graph text. */
export const TEXT_MAX = { label: 48, title: 120, body: 4_000 } as const;

const segmenter = new Intl.Segmenter(undefined, { granularity: 'grapheme' });

/**
 * Memory text made safe to show as a plain React child (with `dir="auto"` and the `.plain` class): no control,
 * format (bidi overrides, zero-width, tags), private-use or lone-surrogate characters, no U+FFFD, whitespace
 * collapsed, at most `max` grapheme clusters (then « … »).
 */
export function displayText(s: string, max: number): string {
  const clean = s
    .replace(/[\t\n\r\v\f]/g, ' ')
    .replace(/[\p{Cc}\p{Co}\p{Cs}\uFFFD]|(?!\u200D)\p{Cf}/gu, '')
    // The zero-width joiner survives only inside an emoji sequence (family, profession), never between letters.
    .replace(/(?<!\p{Extended_Pictographic}[\uFE0F\u{1F3FB}-\u{1F3FF}]?)\u200D|\u200D(?!\p{Extended_Pictographic})/gu, '')
    .replace(/\s+/g, ' ')
    .trim();
  if (clean.length <= max) return clean;
  let out = '';
  let n = 0;
  for (const { segment } of segmenter.segment(clean)) {
    if (n === max) return out.trimEnd() + '…';
    out += segment;
    n++;
  }
  return out;
}
