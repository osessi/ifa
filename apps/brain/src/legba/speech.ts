import { MAX_REPLY_CHARS } from '@ifa/protocol';
import { SPOKEN_REPLY_CONTINUED_FR, SPOKEN_UNTRUSTED_REPLY_FR } from '../agent/prompts.fr.js';
import type { RpcServer } from '../rpc/server.js';
import { detectSuspicious } from './suspicious.js';

export { SPEECH_SAFE_SOURCES } from './untrusted.js';

/** Longest answer read aloud; the rest stays in the bubble. */
export const SPOKEN_REPLY_MAX_CHARS = 600;

/** Text cleared for the speaker: only `speakable` and `speakTemplate` produce it. */
export type SpokenText = string & { readonly __spoken: unique symbol };

export interface Spoken {
  text: SpokenText;
  /** The caution phrase replaced the text. */
  guarded: boolean;
}

const caution = (): Spoken => ({ text: SPOKEN_UNTRUSTED_REPLY_FR as SpokenText, guarded: true });

/**
 * Agent answer to read aloud: the caution phrase when the turn (history included) drew on
 * external content not cleared for speech, or when the answer itself looks like an injection.
 */
export function speakable(input: { text: string; speechUnsafe: boolean; toolNames?: readonly string[] }): Spoken {
  if (input.speechUnsafe || detectSuspicious(input.text, input.toolNames).length > 0) return caution();
  return { text: spokenReply(input.text) as SpokenText, guarded: false };
}

/** Phrase composed by Ifa (recap, alerts, errors) over sanitised fields; checked once more. */
export function speakTemplate(text: string): Spoken {
  if (detectSuspicious(text).length > 0) return caution();
  return { text: text.trim() as SpokenText, guarded: false };
}

let spokenCount = 0;

/** Utterances sent so far: a question is answerable only while nothing else was said after it. */
export const speechCount = (): number => spokenCount;

/** Asks the core to speak (`voice.reply`), bounded to the protocol's size limit: the only way out to the speaker. */
export function speak(server: Pick<RpcServer, 'notify'>, text: SpokenText, opts: { listenAfter?: boolean } = {}): void {
  const spoken = spokenText(text);
  if (!spoken) return;
  spokenCount++;
  server.notify('voice.reply', { text: spoken, ...(opts.listenAfter ? { listenAfter: true } : {}) });
}

/**
 * Text to speak: trimmed and bounded to `MAX_REPLY_CHARS` (cut at the last space, never splitting
 * a surrogate pair). Empty: nothing to say.
 */
export function spokenText(text: string, max = MAX_REPLY_CHARS): string {
  const t = text.trim();
  if (t.length <= max) return t;
  let cut = t.slice(0, max);
  const space = cut.lastIndexOf(' ');
  if (space > max / 2) cut = cut.slice(0, space);
  else if (/[\uD800-\uDBFF]$/.test(cut)) cut = cut.slice(0, -1);
  return cut.trimEnd();
}

/**
 * Answer read aloud: at most `SPOKEN_REPLY_MAX_CHARS` (cut safely by `spokenText`), followed by a
 * pointer to the bubble when cut.
 */
export function spokenReply(text: string): string {
  const full = text.trim();
  const cut = spokenText(full, SPOKEN_REPLY_MAX_CHARS);
  return cut.length < full.length ? `${cut} ${SPOKEN_REPLY_CONTINUED_FR}` : cut;
}
