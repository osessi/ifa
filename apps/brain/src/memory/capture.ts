import type { Trigger } from '../agent/conversation.js';
import type { TurnResult } from '../agent/loop.js';
import type { TaintFlags } from '../legba/untrusted.js';
import { redact } from '../log/redact.js';
import type { SettingsReader } from '../tools/types.js';
import { readMemorySettings } from './settings.js';
import type { MemoryStore } from './store.js';

/** One finished agent turn, as handed to memory by the agent service. */
export interface CapturedTurn {
  turnId: string;
  conversationId: string;
  trigger: Trigger;
  userText: string;
  reply: string;
  tools: TurnResult['tools'];
  flags: TaintFlags;
  startedAt: number;
  endedAt: number;
  messageRange: TurnResult['messageRange'];
}

/** Agent service → memory. `turnEnded(null)`: the turn was cancelled or failed. */
export interface MemoryHooks {
  turnStarted(turnId: string): void;
  turnEnded(t: CapturedTurn | null): void;
}

/** Tools that only carry out a command: such short turns are kept searchable but not mined for facts. */
export const COMMAND_TOOLS: readonly string[] = [
  'apps_open',
  'files_open',
  'files_reveal',
  'media_control',
  'music_play',
  'system_volume',
  'time_now',
];
const LOOKUP_TOOLS: readonly string[] = ['memory_search', 'screen_time'];

/** Redacted before the cut: a cut key would no longer match its pattern. */
const SUMMARY_MAX = 200;

const head = (text: string, max: number) => Array.from(text).slice(0, max).join('');
/** Words that announce a one-time code (FR + EN, accents optional); a postal code is not one. */
const CODE_WORD =
  '(?<![\\p{L}\\d])(?:codes?(?!\\s+posta)|otp|2fa|pin|passcode|one[- ]time|v[ée]rification|verify|confirmation|s[ée]curit[ée]|security|authenti(?:fication|cation)|usage unique)(?![\\p{L}])';
/** 4 to 8 digits, optionally grouped by a space or a dash. */
const CODE_DIGITS = '(?<!\\d)\\d(?:[ -]?\\d){3,7}(?!\\d)';
const NEAR = '[^\\n]{0,40}?';
const CODE_AFTER_WORD = new RegExp(`(${CODE_WORD}${NEAR})${CODE_DIGITS}`, 'giu');
const CODE_BEFORE_WORD = new RegExp(`${CODE_DIGITS}(?=${NEAR}${CODE_WORD})`, 'giu');
/** One-time codes read on a screen or in a message are never remembered, even when quoted. */
const maskCodes = (text: string) => text.replace(CODE_AFTER_WORD, '$1[code]').replace(CODE_BEFORE_WORD, '[code]');

/** The store flattens line breaks, so a label written inside a field would pass for a real speaker. */
const field = (text: string) => maskCodes(redact(text)).replace(/\b(Utilisateur|Ifa|Actions)\s*:/gi, '« $1 » :');

/**
 * Stores a finished turn as a `conversation` episode; `null` when nothing is stored. Only the
 * user's words, the reply and the tool summaries go in (never raw tool outputs), secrets and
 * one-time codes redacted.
 */
export function captureTurn(
  store: MemoryStore,
  t: CapturedTurn,
  deps: { settings: SettingsReader; localOnlySources: string[] },
): string | null {
  if (!readMemorySettings(deps.settings).enabled) return null;
  const names = t.tools.map((x) => x.name);
  // A request to forget is not itself remembered.
  if (names.includes('memory_forget')) return null;
  if (names.length > 0 && names.every((n) => LOOKUP_TOOLS.includes(n)) && t.reply.length < 200) return null;

  const userText = field(t.userText);
  const content = [
    `Utilisateur : ${userText}`,
    `Ifa : ${field(t.reply)}`,
    ...t.tools.map((x) => `Actions : ${head(field(x.summary), SUMMARY_MAX)} (${x.status})`),
  ].join('\n');
  const command = names.length > 0 && names.every((n) => COMMAND_TOOLS.includes(n)) && Array.from(t.userText).length <= 80;
  return store.createEpisode({
    ts: t.startedAt,
    endedAt: t.endedAt,
    source: 'conversation',
    conversationId: t.conversationId,
    turnId: t.turnId,
    messageRange: t.messageRange,
    title: head(userText, 80),
    content,
    importance: command ? 0.2 : 0.4,
    localOnly: t.flags.localOnly || deps.localOnlySources.includes('conversations'),
    tainted: t.flags.tainted,
    extraction: command ? 'skipped' : 'pending',
  });
}
