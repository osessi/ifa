/** Comparable form of a name: no accents, lowercase, separators as single spaces. */
export function normName(s: string): string {
  return s
    .normalize('NFKD')
    .replace(/\p{M}/gu, '')
    .toLowerCase()
    .replace(/[\p{Pd}_.'’]/gu, ' ')
    .replace(/\s+/gu, ' ')
    .trim();
}

/** Control and format characters removed (whitespace ones become spaces), whitespace collapsed, cut at `max` code points. */
export function cleanText(s: string, max: number): string {
  const flat = s
    .replace(/[\p{Cc}\p{Cf}]/gu, (c) => (/\s/u.test(c) ? ' ' : ''))
    .replace(/\s+/gu, ' ')
    .trim();
  return Array.from(flat).slice(0, max).join('').trimEnd();
}

const PREDICATE = /^[a-z][a-z0-9_]{0,63}$/;

/** Snake-case predicate (`works_at`); anything that does not fit becomes `related_to`. */
export function normPredicate(s: string): string {
  const p = normName(s).replace(/ /g, '_');
  return PREDICATE.test(p) ? p : 'related_to';
}
