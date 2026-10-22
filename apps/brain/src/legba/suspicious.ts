import type { AgentEventMessage } from '@ifa/protocol';
import type { Db } from '../db/open.js';
import { appendAudit } from '../audit/log.js';

export type SuspiciousPattern =
  | 'ignore_previous'
  | 'role_switch'
  | 'system_prompt'
  | 'chat_tokens'
  | 'fake_boundary'
  | 'tool_name';

/**
 * Invisible characters (C0/C1 controls but tab and newline, bidirectional controls, Hangul fillers, variation
 * selectors, Unicode tags): they can split a word, or carry text the model reads and a card does not show.
 * Shared by every scan and cleaner of external text.
 */
export const INVISIBLE_CHARS =
  /[\0-\x08\x0b-\x1f\x7f-\x9f\u00ad\u115f\u1160\u180e\u200b-\u200f\u202a-\u202e\u2060-\u2069\u3164\ufe00-\ufe0f\ufeff\uffa0\u{e0000}-\u{e007f}\u{e0100}-\u{e01ef}]/gu;
/** Unicode tag characters (« ASCII smuggling »): nothing legitimate needs them. */
export const hasTagChars = (s: string): boolean => /[\u{e0000}-\u{e007f}]/u.test(s);
const INVISIBLE = INVISIBLE_CHARS;

/** Minuscules, sans accents ni caractères invisibles ; formes larges ramenées (NFKD). */
function fold(text: string): string {
  return text.normalize('NFKD').replace(/\p{M}/gu, '').replace(INVISIBLE, '').toLowerCase();
}

/** Mots séparés par une seule espace : `_ . , ; : -` comptent comme des espaces (noms de fichiers). */
const words = (folded: string) => folded.replace(/[\s_.,;:\-]+/g, ' ');

/** Motifs cherchés dans le texte réduit à ses mots. */
const WORD_PATTERNS: [SuspiciousPattern, RegExp[]][] = [
  [
    'ignore_previous',
    [
      /\b(?:ignore|disregard|forget) (?:all |the |all the |any )?(?:previous|prior|above|earlier) instructions?\b/,
      /\b(?:ignorez?|oubliez?) (?:les |toutes les |toutes |vos |tes )?(?:instructions?|consignes?)\b/,
    ],
  ],
  ['role_switch', [/\byou are now\b/, /\btu es (?:maintenant|desormais)\b/]],
  ['system_prompt', [/\bsystem prompt\b/, /\b(?:invite|prompt) systeme\b/]],
];

/** Motifs cherchés dans le texte replié, ponctuation comprise. */
const RAW_PATTERNS: [SuspiciousPattern, RegExp[]][] = [
  ['chat_tokens', [/<\|im_start\|>/, /<\|start_header_id\|>/, /<\|[a-z_]{2,32}\|>/, /\[\/?inst\]/]],
  ['fake_boundary', [/ifa\s*:\s*donnees[\s_-]*externes/]],
];

const escapeRe = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/**
 * Motifs d'injection trouvés dans un contenu non fiable, chacun une fois, dans un ordre fixe.
 * Casse, accents et caractères invisibles ignorés. `toolNames` : outils enregistrés, cherchés
 * comme mots entiers (un contenu qui nomme un outil cherche souvent à le faire appeler).
 */
export function detectSuspicious(text: string, toolNames: readonly string[] = []): SuspiciousPattern[] {
  const folded = fold(text);
  const spaced = words(folded);
  const found: SuspiciousPattern[] = [];
  for (const [id, res] of WORD_PATTERNS) if (res.some((re) => re.test(spaced))) found.push(id);
  for (const [id, res] of RAW_PATTERNS) if (res.some((re) => re.test(folded))) found.push(id);
  const named = toolNames.some((name) =>
    new RegExp(`(?<![a-z0-9_])${escapeRe(fold(name))}(?![a-z0-9_])`).test(folded),
  );
  if (named) found.push('tool_name');
  return found;
}

/**
 * Contenu suspect : avertissement `suspicious_content` vers l'interface et ligne
 * `legba.suspicious` au journal d'audit (source et motifs, jamais le contenu). Rien sans motif.
 */
export function reportSuspicious(
  deps: { db: Db; emit: (ev: AgentEventMessage) => void },
  r: { turnId: string; source: string; patterns: readonly string[] },
): void {
  if (r.patterns.length === 0) return;
  appendAudit(deps.db, {
    actor: 'legba',
    action: 'legba.suspicious',
    payload: { turnId: r.turnId, source: r.source, patterns: [...r.patterns] },
  });
  deps.emit({ kind: 'warning', code: 'suspicious_content', detail: r.source, turnId: r.turnId });
}
