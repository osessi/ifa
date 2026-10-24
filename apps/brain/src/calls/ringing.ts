import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { sanitizeSender } from '../daily/notices.js';
import { CALL_SPOKEN_FR } from './phrases.fr.js';

// Incoming calls: the core reads the banner and presses its buttons; the brain owns the owner's call
// settings, the do-not-disturb state and the spoken phrase. The caller's name is untrusted text: it is
// spoken only when name-shaped, never logged, never audited, never sent to a model.

export const CALLS_ANNOUNCE_KEY = 'calls.announce';
export const CALLS_ANSWER_KEY = 'calls.answer';

export interface RingingDeps {
  db: Db;
  get: (key: string) => unknown;
  /** Manual do-not-disturb is on (the quiet moments are the core's to judge). */
  dndOn: () => boolean;
}

/** `calls.ringing`: both settings on unless set to `false`; under do-not-disturb, a card and no voice. */
export function ringing(p: { app: string | null; caller: string | null }, deps: RingingDeps) {
  const announce = deps.get(CALLS_ANNOUNCE_KEY) !== false;
  const answer = announce && deps.get(CALLS_ANSWER_KEY) !== false;
  const text = announce && !deps.dndOn() ? CALL_SPOKEN_FR(sanitizeSender(p.caller)) : null;
  appendAudit(deps.db, { actor: 'system', action: 'call.ringing', payload: { announce, answer, spoken: text !== null } });
  return { announce, answer, text };
}

/** `calls.answered`: the owner's answer, pressed by the core (no names). */
export function answered(db: Db, p: { action: 'answer' | 'decline'; via: 'voice' | 'click'; ok: boolean }): void {
  appendAudit(db, { actor: 'user', action: `call.${p.action}`, payload: { via: p.via, ok: p.ok } });
}
