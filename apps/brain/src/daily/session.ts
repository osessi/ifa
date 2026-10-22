import type { Db } from '../db/open.js';
import type { SettingsReader } from '../tools/types.js';
import { GREETING_FR, GREETING_RECAP_FR } from './phrases.fr.js';
import { recapSettings } from './recap/run.js';
import { endSession, lastSession, recapCreatedBetween, reopenSession, sessionStartedBetween, startSession } from './repo.js';
import { epochToLocal, localToEpoch } from './time.js';
import { firstNameSetting } from './user.js';

/** An absence (sleep, lock) at least this long starts a new session on wake or unlock. */
export const SESSION_GAP_MS = 3 * 3_600_000;

export type PowerState = 'launch' | 'sleep' | 'wake' | 'lock' | 'unlock';
/** `recapDue`: no recap stored yet this local day (one that died unfinished does not count). */
export type SessionStart = { reason: 'launch' | 'return'; firstOfDay: boolean; recapDue: boolean };

const shiftDate = (date: string, days: number) => {
  const t = new Date(`${date}T00:00:00Z`);
  t.setUTCDate(t.getUTCDate() + days);
  return t.toISOString().slice(0, 10);
};

/** Bounds of the local day holding `at`, a day starting at `startsAt` ('HH:MM'). */
function localDay(at: number, startsAt: string, timeZone: string): [number, number] {
  const local = epochToLocal(at, timeZone);
  const date = local.slice(11) < startsAt ? shiftDate(local.slice(0, 10), -1) : local.slice(0, 10);
  return [localToEpoch(`${date}T${startsAt}`, timeZone), localToEpoch(`${shiftDate(date, 1)}T${startsAt}`, timeZone)];
}

/**
 * Sessions from power events, kept in `sessions` (so a brain restart neither greets nor recaps again): `launch` starts
 * one; `sleep`/`lock` end it; `wake`/`unlock` after an absence of at least `SESSION_GAP_MS` start a new one (`return`),
 * a shorter absence reopens it.
 */
export class SessionTracker {
  constructor(
    private readonly deps: {
      db: Db;
      settings: SettingsReader;
      now: () => number;
      timeZone: () => string;
      onSessionStart: (s: SessionStart) => void;
    },
  ) {}

  power(state: PowerState, at: number): void {
    const { db } = this.deps;
    // Never later than our own clock.
    const t = Math.min(at, this.deps.now());
    const last = lastSession(db);
    if (state === 'sleep' || state === 'lock') {
      // The first of lock and sleep is when the absence began.
      if (last) endSession(db, last.id, t);
      return;
    }
    if (state === 'launch') {
      // The same launch, told again to a restarted brain.
      if (sessionStartedBetween(db, t, t + 1)) return;
      // The app stopped without telling when: the session ends where it is known to have run.
      if (last && last.endedAt === null) endSession(db, last.id, last.startedAt);
      return this.begin('launch', t);
    }
    // Wake or unlock: nothing to come back to before a launch, or while the session is open.
    if (!last || last.endedAt === null) return;
    if (t - last.endedAt < SESSION_GAP_MS) return reopenSession(db, last.id);
    this.begin('return', t);
  }

  /**
   * After a brain restart: the open session started this local day but its recap was never stored (the brain stopped
   * mid-recap), so it is still due. Returns the start of that local day, or null.
   */
  recapPending(): number | null {
    const last = lastSession(this.deps.db);
    if (!last || last.endedAt !== null) return null;
    const [from, to] = this.day(this.deps.now());
    return last.startedAt >= from && !recapCreatedBetween(this.deps.db, from, to) ? from : null;
  }

  private day(t: number): [number, number] {
    return localDay(t, recapSettings(this.deps.settings).dayStartsAt, this.deps.timeZone());
  }

  private begin(reason: SessionStart['reason'], t: number): void {
    const { db } = this.deps;
    const [from, to] = this.day(t);
    const firstOfDay = !sessionStartedBetween(db, from, to);
    startSession(db, t, reason);
    this.deps.onSessionStart({ reason, firstOfDay, recapDue: !recapCreatedBetween(db, from, to) });
  }
}

/**
 * The setup assistant is open or due (the core's `first_launch` rule: `setup.completed` not true, unless an install from
 * before the assistant: a preset chosen, neither `setup.completed` nor `setup.step`). The core starts a new session
 * when setup completes.
 */
export function setupPending(settings: SettingsReader): boolean {
  const completed = settings.get('setup.completed');
  if (completed === true) return false;
  const oldInstall = completed == null && settings.get('models.preset') != null && settings.get('setup.step') == null;
  return !oldInstall;
}

/** What a session start says: nothing (setup pending), the greeting, or the greeting around the morning recap. */
export function sessionPlan(s: SessionStart, settings: SettingsReader): { greet: boolean; recap: boolean } {
  if (setupPending(settings)) return { greet: false, recap: false };
  return {
    greet: settings.get('voice.greeting') !== false && (s.reason === 'launch' || s.firstOfDay),
    recap: s.recapDue && recapSettings(settings).enabled,
  };
}

/**
 * The greeting card's title and the spoken greeting (with the recap's templates when there is one), and until when it
 * may still be said: « Bonjour » until 18:00, « Bonsoir » until the next local day starts.
 */
export function greeting(
  settings: SettingsReader,
  at: number,
  timeZone: string,
  recapSpoken: string | null,
): { title: string; spoken: string; validUntil: number } {
  const name = firstNameSetting(settings);
  const local = epochToLocal(at, timeZone);
  const hour = Number(local.slice(11, 13));
  const title = GREETING_FR(name, hour);
  const validUntil = hour < 18 ? localToEpoch(`${local.slice(0, 10)}T18:00`, timeZone) : localDay(at, recapSettings(settings).dayStartsAt, timeZone)[1];
  return { title, spoken: recapSpoken === null ? title : GREETING_RECAP_FR(name, hour, recapSpoken), validUntil };
}
