/** Contrast checks over `tokens.css` (used by the tests). */

export type TokenSet = Record<string, string>;

function luminance(hex: string): number {
  if (!/^#[0-9a-f]{6}$/i.test(hex)) throw new Error(`not a #rrggbb colour: ${hex}`);
  const [r, g, b] = [1, 3, 5].map((i) => {
    const c = parseInt(hex.slice(i, i + 2), 16) / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
}

/** WCAG 2 contrast ratio of two `#rrggbb` colours (1 to 21). */
export function contrastRatio(fg: string, bg: string): number {
  const [hi, lo] = [luminance(fg), luminance(bg)].sort((a, b) => b - a);
  return (hi! + 0.05) / (lo! + 0.05);
}

/**
 * Custom-property declarations of each rule, keyed by selector; rules inside an at-rule are
 * keyed `"<at-rule prelude> <selector>"`. Only what `tokens.css` uses (one selector per rule,
 * one level of `@media`).
 */
export function parseRules(css: string): Record<string, TokenSet> {
  const src = css.replace(/\/\*[\s\S]*?\*\//g, '');
  const rules: Record<string, TokenSet> = {};
  const stack: string[] = [];
  let start = 0;
  for (let i = 0; i < src.length; i++) {
    const ch = src[i];
    if (ch === '{') {
      stack.push(src.slice(start, i).trim().replace(/\s+/g, ' '));
      start = i + 1;
    } else if (ch === '}') {
      const body = src.slice(start, i);
      const selector = stack.pop();
      if (selector !== undefined && !selector.startsWith('@')) {
        const key = [...stack, selector].join(' ');
        const decls: TokenSet = {};
        for (const m of body.matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)) decls[m[1]!] = m[2]!.trim();
        rules[key] = { ...rules[key], ...decls };
      }
      start = i + 1;
    }
  }
  return rules;
}

/**
 * Resolved token sets: `light`, `dark`, `light-more`, `dark-more` (increased contrast), and
 * `light-<accent>` / `dark-<accent>` for each accent option.
 */
export function parseTokens(css: string): Record<string, TokenSet> {
  const rules = parseRules(css);
  const light = rules[':root'] ?? {};
  const dark = { ...light, ...rules[':root[data-theme="dark"]'] };
  const sets: Record<string, TokenSet> = {
    light,
    dark,
    'light-more': { ...light, ...rules[':root[data-contrast="more"]'] },
    'dark-more': { ...dark, ...rules[':root[data-theme="dark"][data-contrast="more"]'] },
  };
  for (const key of Object.keys(rules)) {
    const accent = /^:root\[data-accent="([\w-]+)"\]$/.exec(key)?.[1];
    if (!accent) continue;
    sets[`light-${accent}`] = { ...light, ...rules[key] };
    sets[`dark-${accent}`] = { ...dark, ...rules[`:root[data-theme="dark"][data-accent="${accent}"]`] };
  }
  return sets;
}
