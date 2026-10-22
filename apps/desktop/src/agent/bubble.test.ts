import { riskSchema } from '@ifa/protocol';
import { describe, expect, it } from 'vitest';
import { parseRules } from '../theme/contrast';
import tokens from '../theme/tokens.css?raw';
import bubbleCss from './bubble.css?raw';
import { RISK_RULE } from './Bubble';

describe('bubble styles', () => {
  it('risk_styles_cover_every_risk', () => {
    const defined = parseRules(tokens)[':root'] ?? {};
    for (const risk of riskSchema.options) {
      const token = RISK_RULE[risk];
      expect(token, risk).toMatch(/^--/);
      expect(defined[token], `${risk} → ${token}`).toBeDefined();
    }
    // The prescribed rules: an outside action wears the accent, an irreversible one the danger colour.
    expect(RISK_RULE.external).toBe('--accent');
    expect(RISK_RULE.local_write).toBe('--text-2');
    expect(RISK_RULE.irreversible).toBe('--danger');
  });

  it('bubble_never_exceeds_240', () => {
    // The core caps the window at 240 px (window.rs geometry tests); the content never outgrows it.
    const rule = /(?:^|\n)\.bubble \{([^}]*)\}/.exec(bubbleCss)?.[1] ?? '';
    expect(rule).toMatch(/\bmax-height:\s*240px;/);
  });
});
