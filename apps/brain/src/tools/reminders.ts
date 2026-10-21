import { z } from 'zod';
import { recurrenceSchema, reminderChannelSchema, weekdaySchema, type Recurrence } from '@ifa/protocol';
import type { ReminderAction, ReminderRow } from '../daily/reminders.js';
import { cleanText } from '../daily/repo.js';
import { epochToLocal, localToEpoch, parseWhen } from '../daily/time.js';
import { ToolError, UNTRUSTED_OUTPUT, type DailyApi, type ToolCtx, type ToolDeps, type ToolSpec } from './types.js';

// Reminder tools: `read` with side effects (Ifa's own encrypted database, all undoable), so free on a clean turn
// and confirmed on a tainted one (`legba/policy.ts`).

const DAY = 86_400_000;
/** Rows read to filter or match: the panel never holds more active reminders than this in practice. */
const SCAN_LIMIT = 200;
const MAX_CANDIDATES = 10;
const MAX_LISTED = 100;

/** Undo snapshot: a symbol key, so never serialised to the model. */
const BEFORE: unique symbol = Symbol('before');

const localTime = z
  .string()
  .regex(/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}$/)
  .describe('Heure locale de l’utilisateur, format AAAA-MM-JJTHH:mm.');

export const timeZoneOf = (deps: ToolDeps) => deps.timeZone ?? Intl.DateTimeFormat().resolvedOptions().timeZone;

export function dailyOf(deps: ToolDeps): DailyApi {
  if (!deps.daily) throw new ToolError('unavailable', 'Les rappels et les tâches ne sont pas disponibles.');
  return deps.daily;
}

const fmt = new Map<string, Intl.DateTimeFormat>();
/** « mercredi 21 octobre à 15:00 ». */
export function whenFr(ms: number, tz: string): string {
  let f = fmt.get(tz);
  if (!f) {
    f = new Intl.DateTimeFormat('fr-FR', { timeZone: tz, weekday: 'long', day: 'numeric', month: 'long', hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
    fmt.set(tz, f);
  }
  return f.format(ms);
}

const WHEN_ERRORS: Record<'past' | 'too_far' | 'invalid', string> = {
  past: 'Cette heure est déjà passée.',
  too_far: 'Cette date est trop lointaine.',
  invalid: 'Heure invalide.',
};

/** Local 'YYYY-MM-DDTHH:mm' → epoch ms in the future (≤ 5 years), or a ToolError the model can act on. */
export function futureInstant(at: string, deps: ToolDeps): number {
  const r = parseWhen({ at }, deps.now(), timeZoneOf(deps));
  if (!r.ok) throw new ToolError(r.code, WHEN_ERRORS[r.code]);
  return r.ms;
}

/** Case- and accent-insensitive form for `match`. */
export const fold = (s: string) => s.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase();

/** Stored titles may come from an earlier tainted turn: the loop treats this output as untrusted. */
export function ambiguous<T>(candidates: T[]): { error: 'ambiguous'; candidates: T[]; [UNTRUSTED_OUTPUT]: true } {
  return { error: 'ambiguous', candidates: candidates.slice(0, MAX_CANDIDATES), [UNTRUSTED_OUTPUT]: true };
}

/** One row by id, or by title substring; several matches → the candidates. */
export function pick<T extends { id: string; title: string }>(
  rows: T[],
  target: { id?: string | undefined; match?: string | undefined },
): T | T[] {
  if (target.id !== undefined) {
    const row = rows.find((r) => r.id === target.id);
    if (!row) throw new ToolError('not_found', 'Introuvable.');
    return row;
  }
  const needle = fold(target.match ?? '');
  const hits = rows.filter((r) => fold(r.title).includes(needle));
  if (hits.length === 0) throw new ToolError('not_found', 'Aucun élément ne correspond.');
  return hits.length === 1 ? hits[0]! : hits;
}

/** Quoted user text for the bubble and the panel feed: one plain line. */
const quote = (s: string) => `« ${cleanText(s)} »`;

/** The most recently rung reminder still ringing. */
function latestRinging(daily: DailyApi): ReminderRow | null {
  return daily.ringing().reduce<ReminderRow | null>((best, r) => (best === null || r.dueAt > best.dueAt ? r : best), null);
}

const reminderView = (r: ReminderRow, tz: string) => ({ id: r.id, title: r.title, when_fr: whenFr(r.dueAt, tz) });

// --- reminder_create ---------------------------------------------------------

const repeatInput = z.object({
  freq: z.enum(['daily', 'weekly', 'monthly', 'yearly']),
  interval: z.number().int().min(1).max(99).default(1).describe('1 : chaque période ; 2 : une sur deux…'),
  byWeekday: z.array(weekdaySchema).min(1).max(7).optional().describe('Jours, obligatoire et seulement pour weekly.'),
  until: localTime.optional().describe('Dernière occurrence, heure locale.'),
});

const createInput = z.object({
  text: z.string().trim().min(1).max(200).describe('Ce qu’il faut rappeler, court.'),
  at: localTime.describe('Heure locale du rappel (première occurrence si répété), format AAAA-MM-JJTHH:mm.'),
  prealert_min: z.number().int().min(0).max(1440).optional().describe('Minutes de pré-alerte ; défaut des réglages.'),
  channel: reminderChannelSchema.optional(),
  repeat: repeatInput.optional(),
});
type CreateInput = z.infer<typeof createInput>;

interface CreateOutput {
  id: string;
  when_fr: string;
}

function recurrenceOf(repeat: CreateInput['repeat'], tz: string): Recurrence | null {
  if (!repeat) return null;
  let until: number | undefined;
  try {
    until = repeat.until === undefined ? undefined : localToEpoch(repeat.until, tz);
  } catch {
    throw new ToolError('invalid_repeat', 'Répétition invalide.');
  }
  const parsed = recurrenceSchema.safeParse({ ...repeat, until });
  if (!parsed.success) throw new ToolError('invalid_repeat', 'Répétition invalide : les jours vont seulement avec weekly.');
  return parsed.data;
}

export function reminderCreateTool(deps: ToolDeps): ToolSpec<CreateInput, CreateOutput> {
  return {
    name: 'reminder_create',
    description:
      'Crée un rappel à une heure locale précise (ponctuel ou répété). Rend son identifiant et sa date en clair (when_fr) à reprendre dans la réponse.',
    risk: 'read',
    sideEffects: true,
    output: 'trusted',
    input: createInput,
    summarize: (i) => {
      let when = i.at;
      try {
        when = whenFr(localToEpoch(i.at, timeZoneOf(deps)), timeZoneOf(deps));
      } catch {
        // An invalid time is refused by `run`; the summary shows it as given.
      }
      return `Créer le rappel ${quote(i.text)} pour ${when}`;
    },
    async run(i, ctx: ToolCtx) {
      const daily = dailyOf(deps);
      const tz = timeZoneOf(deps);
      const at = futureInstant(i.at, deps);
      const recurrence = recurrenceOf(i.repeat, tz);
      let row: ReminderRow;
      try {
        row = daily.createReminder({
          title: i.text,
          at,
          ...(i.prealert_min !== undefined ? { prealertMin: i.prealert_min } : {}),
          ...(i.channel ? { channel: i.channel } : {}),
          recurrence,
          createdBy: 'agent',
          speechUnsafe: ctx.speechUnsafe ?? false,
          turnId: ctx.turnId,
        });
      } catch (e) {
        if (e instanceof RangeError) throw new ToolError('invalid_repeat', 'Répétition invalide.');
        throw e;
      }
      return { id: row.id, when_fr: whenFr(row.dueAt, tz) };
    },
    async undo(out) {
      if (!dailyOf(deps).actOnReminder(out.id, { action: 'cancel' }, 'agent')) {
        throw new ToolError('undo_unavailable', 'Annulation impossible.');
      }
    },
  };
}

// --- reminder_list -----------------------------------------------------------

const listInput = z.object({ range: z.enum(['today', 'tomorrow', 'week', 'all']).default('week') });
type ListInput = z.infer<typeof listInput>;

export function reminderListTool(deps: ToolDeps): ToolSpec<ListInput, unknown> {
  return {
    name: 'reminder_list',
    description: 'Liste les rappels à venir, en retard ou qui sonnent (aujourd’hui, demain, 7 jours ou tous).',
    risk: 'read',
    sideEffects: false,
    // Titles may have been written during an earlier tainted turn.
    output: 'untrusted',
    source: 'ifa',
    input: listInput,
    summarize: () => 'Lire les rappels',
    async run(i) {
      const tz = timeZoneOf(deps);
      const now = deps.now().getTime();
      const today = epochToLocal(now, tz).slice(0, 10);
      const tomorrow = epochToLocal(localToEpoch(`${today}T12:00`, tz) + DAY, tz).slice(0, 10);
      const day = (r: ReminderRow) => epochToLocal(r.dueAt, tz).slice(0, 10);
      // Overdue, ringing and missed rows always count as today's.
      const keep: Record<ListInput['range'], (r: ReminderRow) => boolean> = {
        today: (r) => day(r) <= today,
        tomorrow: (r) => day(r) === tomorrow,
        week: (r) => r.dueAt < now + 7 * DAY,
        all: () => true,
      };
      const items = dailyOf(deps)
        .listReminders('active', SCAN_LIMIT)
        .filter(keep[i.range])
        .slice(0, MAX_LISTED)
        .map((r) => ({ ...reminderView(r, tz), state: r.state, late: r.late, repeats: r.recurrence !== null }));
      return { items };
    },
  };
}

// --- reminder_change ---------------------------------------------------------

const changeInput = z.object({
  id: z.string().min(1).max(64).optional(),
  match: z.string().trim().min(1).max(100).optional().describe('Mot du titre, si l’identifiant est inconnu.'),
  action: z.enum(['snooze', 'reschedule', 'cancel']),
  minutes: z.number().int().min(1).max(10080).optional().describe('Pour snooze : dans combien de minutes.'),
  at: localTime.optional().describe('Pour reschedule : nouvelle heure locale.'),
});
type ChangeInput = z.infer<typeof changeInput>;

interface ActOutput {
  id: string;
  when_fr: string | null;
  [BEFORE]?: ReminderRow;
}

/** Without id or match: the reminder ringing now (« décale-le de 10 minutes »). */
function targetReminder(deps: ToolDeps, target: { id?: string | undefined; match?: string | undefined }) {
  const daily = dailyOf(deps);
  if (target.id === undefined && target.match === undefined) {
    const r = latestRinging(daily);
    if (!r) throw new ToolError('nothing_ringing', 'Aucun rappel ne sonne.');
    return r;
  }
  return pick(daily.listReminders('active', SCAN_LIMIT), target);
}

function applyAct(deps: ToolDeps, row: ReminderRow, action: ReminderAction): ActOutput {
  const next = dailyOf(deps).actOnReminder(row.id, action, 'agent');
  if (!next) throw new ToolError('not_found', 'Ce rappel est déjà terminé.');
  const active = next.state !== 'done' && next.state !== 'cancelled';
  return { id: row.id, when_fr: active ? whenFr(next.dueAt, timeZoneOf(deps)) : null, [BEFORE]: row };
}

async function restore(deps: ToolDeps, out: ActOutput): Promise<void> {
  const before = out[BEFORE];
  if (!before || !dailyOf(deps).restoreReminder(before, 'agent')) throw new ToolError('undo_unavailable', 'Annulation impossible.');
}

const CHANGE_VERB = { snooze: 'Décaler', reschedule: 'Déplacer', cancel: 'Annuler' } as const;

export function reminderChangeTool(deps: ToolDeps): ToolSpec<ChangeInput, ActOutput | ReturnType<typeof ambiguous>> {
  return {
    name: 'reminder_change',
    description:
      'Décale (snooze, en minutes), déplace (reschedule, nouvelle heure locale) ou annule (cancel) un rappel, désigné par id ou par un mot de son titre (match) ; sans les deux, celui qui sonne. Plusieurs correspondances : présente les candidats et demande lequel.',
    risk: 'read',
    sideEffects: true,
    output: 'trusted',
    input: changeInput,
    summarize: (i) => {
      const what = `${CHANGE_VERB[i.action]} le rappel${i.match ? ` ${quote(i.match)}` : ''}`;
      if (i.action === 'snooze' && i.minutes) return `${what} de ${i.minutes} min`;
      return i.action === 'reschedule' && i.at ? `${what} au ${i.at.replace('T', ' à ')}` : what;
    },
    async run(i) {
      let action: ReminderAction;
      if (i.action === 'reschedule') {
        if (!i.at) throw new ToolError('missing_at', 'Il manque la nouvelle heure.');
        action = { action: 'reschedule', at: futureInstant(i.at, deps) };
      } else {
        action = i.action === 'snooze' ? { action: 'snooze', ...(i.minutes ? { minutes: i.minutes } : {}) } : { action: 'cancel' };
      }
      const found = targetReminder(deps, i);
      if (Array.isArray(found)) return ambiguous(found.map((r) => reminderView(r, timeZoneOf(deps))));
      return applyAct(deps, found, action);
    },
    async undo(out) {
      if ('error' in out) return;
      await restore(deps, out);
    },
  };
}

// --- reminder_done -----------------------------------------------------------

const doneInput = z.object({ id: z.string().min(1).max(64).optional() });
type DoneInput = z.infer<typeof doneInput>;

export function reminderDoneTool(deps: ToolDeps): ToolSpec<DoneInput, ActOutput> {
  return {
    name: 'reminder_done',
    description:
      'Marque un rappel comme fait (« c’est fait »). Sans id : celui qui sonne en ce moment. Un rappel répété passe à sa prochaine occurrence.',
    risk: 'read',
    sideEffects: true,
    output: 'trusted',
    input: doneInput,
    summarize: () => 'Marquer le rappel comme fait',
    async run(i) {
      return applyAct(deps, targetReminder(deps, i) as ReminderRow, { action: 'done' });
    },
    undo: (out) => restore(deps, out),
  };
}
