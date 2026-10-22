import { randomUUID } from 'node:crypto';
import { AUTOMATIONS_MAX, MIN_GRANT_GAP_MS, recurrenceSchema, weekdaySchema, type AutomationSchedule, type Recurrence } from '@ifa/protocol';
import { catalogApp } from '../tasks/catalog.js';
import type { SendGrantApp } from '../tasks/grants.js';
import { z } from 'zod';
import { TooManyAutomationsError, validateSchedule, type ScheduleError } from '../daily/automations.js';
import { AUTOMATION_STATUS_FR, AUTOMATION_WHEN_FR } from '../daily/phrases.fr.js';
import { cleanText, type AutomationRow } from '../daily/repo.js';
import { epochToLocal, localToEpoch } from '../daily/time.js';
import { fold, timeZoneOf, whenFr } from './reminders.js';
import { ToolError, type AutomationApi, type ToolCtx, type ToolDeps, type ToolSpec } from './types.js';

// Automation tools. Creating one is the owner's alone (`OWNER_ONLY_TOOLS`): click-confirmed, never from a tainted or
// scheduled turn, and the stored instruction is the owner's own message, never the model's words.

const INSTRUCTION_MAX = 500;
const MAX_CANDIDATES = 10;
/** State before a pause or resume (undo; symbol key, never serialised). */
const BEFORE: unique symbol = Symbol('before');

export function automationsOf(deps: ToolDeps): AutomationApi {
  if (!deps.automations) throw new ToolError('unavailable', 'Les automatisations ne sont pas disponibles.');
  return deps.automations;
}

const quote = (s: string) => `« ${cleanText(s)} »`;
const cut = (s: string, max: number) => Array.from(s).slice(0, max).join('');

/** « tous les jours à 18:00 » of a stored automation. */
export function scheduleFr(a: Pick<AutomationRow, 'schedule' | 'createdAt'>, tz: string): string {
  return AUTOMATION_WHEN_FR(a.schedule, a.schedule.date ?? epochToLocal(a.createdAt, tz).slice(0, 10));
}

const SCHEDULE_ERRORS: Record<ScheduleError, string> = {
  too_frequent: 'Les heures doivent être espacées d’au moins 15 minutes.',
  past: 'Cette heure est déjà passée.',
  too_far: 'Cette date est trop lointaine.',
  invalid: 'Programmation invalide.',
};

// --- automation_create -----------------------------------------------------------

const hhmm = z.string().regex(/^([01]\d|2[0-3]):[0-5]\d$/);
const createInput = z.object({
  title: z.string().trim().min(1).max(80).describe('Nom court de l’automatisation.'),
  times: z.array(hhmm).min(1).max(24).describe('Heures locales HH:mm, au moins 15 minutes d’écart.'),
  date: z
    .string()
    .regex(/^\d{4}-\d{2}-\d{2}$/)
    .optional()
    .describe('AAAA-MM-JJ : le jour d’une automatisation ponctuelle, ou le premier jour d’une répétition.'),
  repeat: z
    .object({
      freq: z.enum(['daily', 'weekly', 'monthly', 'yearly']),
      interval: z.number().int().min(1).max(99).default(1),
      byWeekday: z.array(weekdaySchema).min(1).max(7).optional().describe('Jours, obligatoire et seulement pour weekly.'),
      until: z
        .string()
        .regex(/^\d{4}-\d{2}-\d{2}$/)
        .optional()
        .describe('Dernier jour, AAAA-MM-JJ.'),
    })
    .optional(),
  sends: z
    .object({ app: z.string().trim().min(1).max(80), recipient: z.string().trim().min(1).max(80), text: z.string().min(1).max(1000) })
    .optional()
    .describe('Seulement si l’automatisation envoie un message fixe à un destinataire précis.'),
});
type CreateInput = z.infer<typeof createInput>;

function scheduleOf(i: CreateInput, tz: string): AutomationSchedule {
  let repeat: Recurrence | null = null;
  if (i.repeat) {
    let until: number | undefined;
    try {
      until = i.repeat.until === undefined ? undefined : localToEpoch(`${i.repeat.until}T23:59`, tz);
    } catch {
      throw new ToolError('invalid_repeat', 'Répétition invalide.');
    }
    const parsed = recurrenceSchema.safeParse({ ...i.repeat, until });
    if (!parsed.success) throw new ToolError('invalid_repeat', 'Répétition invalide : les jours vont seulement avec weekly.');
    repeat = parsed.data;
  } else if (!i.date) throw new ToolError('missing_date', 'Il faut un jour, ou une répétition.');
  return { times: [...new Set(i.times)].sort(), date: i.date ?? null, repeat };
}

/** The schedule in French for the card; the raw times if it cannot be read (`run` refuses it). */
function whenOf(i: CreateInput, deps: ToolDeps): string {
  try {
    const tz = timeZoneOf(deps);
    return AUTOMATION_WHEN_FR(scheduleOf(i, tz), i.date ?? epochToLocal(deps.now().getTime(), tz).slice(0, 10));
  } catch {
    return i.times.join(', ');
  }
}

interface CreateOutput {
  id: string;
  when_fr: string;
}

const MINUTE_MS = 60_000;
const DAY_MS = 86_400_000;
const WEEKDAYS = ['mo', 'tu', 'we', 'th', 'fr', 'sa', 'su'] as const;

/**
 * The smallest gap between two runs of `s` (a send grant's rate floor), at least 15 min. Gaps across days lose an
 * hour for a daylight-saving change. A one-off runs once: a day.
 */
export function minRunGapMs(s: AutomationSchedule): number {
  const mins = s.times.map((t) => Number(t.slice(0, 2)) * 60 + Number(t.slice(3))).sort((a, b) => a - b);
  let gap = Infinity;
  for (let k = 1; k < mins.length; k++) gap = Math.min(gap, (mins[k]! - mins[k - 1]!) * MINUTE_MS);
  const r = s.repeat;
  let days = Infinity;
  if (r?.freq === 'daily') days = r.interval;
  else if (r?.freq === 'weekly') {
    const on = [...new Set(r.byWeekday ?? [])].map((d) => WEEKDAYS.indexOf(d)).sort((a, b) => a - b);
    days = 7 * r.interval - (on.at(-1)! - on[0]!);
    for (let k = 1; k < on.length; k++) days = Math.min(days, on[k]! - on[k - 1]!);
  } else if (r?.freq === 'monthly') days = 28 * r.interval;
  else if (r?.freq === 'yearly') days = 365 * r.interval;
  // From the last time of a run day to the first time of the next one.
  if (Number.isFinite(days)) gap = Math.min(gap, days * DAY_MS - (mins.at(-1)! - mins[0]!) * MINUTE_MS - 3_600_000);
  return Math.max(MIN_GRANT_GAP_MS, Number.isFinite(gap) ? gap : DAY_MS);
}

/** The app of `sends`: a catalog app (its bundles and hosts), else the installed app `apps.resolve` finds. */
async function sendApp(deps: ToolDeps, name: string): Promise<{ app: SendGrantApp; label: string }> {
  const catalog = catalogApp(name);
  if (catalog) return { app: catalog, label: catalog.labelFr };
  try {
    const { bundleId } = await deps.core.request('apps.resolve', { name });
    return { app: { name, bundleId }, label: name };
  } catch {
    throw new ToolError('unknown_app', 'Application introuvable ; rien n’a été programmé.');
  }
}

/** The core's card, then Touch ID: the owner has the card's 60 s and Touch ID's own wait. */
const GRANT_TIMEOUT_MS = 150_000;

export function automationCreateTool(deps: ToolDeps): ToolSpec<CreateInput, CreateOutput> {
  return {
    name: 'automation_create',
    description:
      'Programme une automatisation : une consigne que Ifa exécutera seul aux heures dites (« tous les jours à 18 h, lis mes mails et fais-moi un résumé »). Seulement quand l’utilisateur le demande lui-même ; ses propres mots sont gardés tels quels. Pour un simple rappel, utilise reminder_create.',
    risk: 'local_write',
    sideEffects: true,
    output: 'trusted',
    input: createInput,
    summarize: (i, c) => {
      const words = c?.ownerText ? ` : ${quote(cut(c.ownerText, 200))}` : '';
      return `Programmer l’automatisation ${quote(i.title)}, ${whenOf(i, deps)}${words}`;
    },
    timeoutMs: GRANT_TIMEOUT_MS + 10_000,
    async run(i, ctx: ToolCtx) {
      // Defence in depth: the loop refuses first (`OWNER_ONLY_TOOLS`).
      if (ctx.trigger === 'schedule' || !ctx.ownerText) throw new ToolError('owner_only', 'Seul le propriétaire peut programmer une automatisation.');
      const auto = automationsOf(deps);
      const tz = timeZoneOf(deps);
      const schedule = scheduleOf(i, tz);
      const v = validateSchedule(schedule, deps.now(), tz);
      if (!v.ok) throw new ToolError(v.code, SCHEDULE_ERRORS[v.code]);
      const id = randomUUID();
      let sends: { app: string; recipient: string } | undefined;
      if (i.sends) {
        if (auto.listAutomations().length >= AUTOMATIONS_MAX) throw new ToolError('too_many', 'Trop d’automatisations ; supprimez-en une d’abord.');
        // The core's card and Touch ID first: refused, cancelled or failed → nothing stored.
        // shortcut: a store failing after the grant (a race on the cap) leaves it to the next sync.
        const { app, label } = await sendApp(deps, i.sends.app);
        const recipient = i.sends.recipient.trim();
        const grant = await auto.grantSend({ automationId: id, app, recipient, text: i.sends.text, minGapMs: minRunGapMs(schedule) });
        if ('error' in grant) throw new ToolError('send_grant_refused', 'Envoi automatique non autorisé ; rien n’a été programmé.');
        sends = { app: label, recipient };
      }
      let row: AutomationRow;
      try {
        row = auto.createAutomation({
          title: i.title,
          instruction: cut(cleanText(ctx.ownerText), INSTRUCTION_MAX),
          schedule,
          turnId: ctx.turnId,
          id,
          ...(sends ? { sends } : {}),
        });
      } catch (e) {
        if (e instanceof TooManyAutomationsError) throw new ToolError('too_many', 'Trop d’automatisations ; supprimez-en une d’abord.');
        if (e instanceof RangeError) throw new ToolError('invalid', SCHEDULE_ERRORS.invalid);
        throw e;
      }
      return { id: row.id, when_fr: scheduleFr(row, tz) };
    },
    async undo(out) {
      if (!automationsOf(deps).removeAutomation(out.id, 'agent')) throw new ToolError('undo_unavailable', 'Annulation impossible.');
    },
  };
}

// --- automation_list -------------------------------------------------------------

export function automationListTool(deps: ToolDeps): ToolSpec<Record<string, never>, unknown> {
  return {
    name: 'automation_list',
    description: 'Liste les automatisations programmées : nom, quand, état et dernier passage (jamais le résultat).',
    risk: 'read',
    sideEffects: false,
    // Titles come from the owner's own clean turns; a run's result never appears here.
    output: 'trusted',
    source: 'ifa',
    input: z.object({}),
    summarize: () => 'Lire les automatisations',
    async run() {
      const auto = automationsOf(deps);
      const tz = timeZoneOf(deps);
      return {
        items: auto.listAutomations().map((a) => {
          const last = auto.lastRun(a.id);
          return {
            id: a.id,
            title: a.title,
            when_fr: scheduleFr(a, tz),
            state: a.state,
            last_run: last ? { status: last.status, label: AUTOMATION_STATUS_FR[last.status], at_fr: whenFr(last.at, tz) } : null,
          };
        }),
      };
    },
  };
}

// --- automation_pause / automation_delete -------------------------------------------

const targetInput = z.object({
  id: z.string().min(1).max(64).optional(),
  match: z.string().trim().min(1).max(80).optional().describe('Mot du nom, si l’identifiant est inconnu.'),
});
type TargetInput = z.infer<typeof targetInput>;

type Ambiguous = { error: 'ambiguous'; candidates: { id: string; title: string; when_fr: string }[] };

/** One automation by id or by a word of its title; several → the candidates (the model asks which). */
function target(deps: ToolDeps, i: TargetInput): AutomationRow | Ambiguous {
  if (i.id === undefined && i.match === undefined) throw new ToolError('missing_target', 'Précisez l’automatisation (id ou mot du nom).');
  const rows = automationsOf(deps).listAutomations();
  if (i.id !== undefined) {
    const row = rows.find((r) => r.id === i.id);
    if (!row) throw new ToolError('not_found', 'Introuvable.');
    return row;
  }
  const needle = fold(i.match!);
  const hits = rows.filter((r) => fold(r.title).includes(needle));
  if (hits.length === 0) throw new ToolError('not_found', 'Aucune automatisation ne correspond.');
  if (hits.length === 1) return hits[0]!;
  const tz = timeZoneOf(deps);
  return { error: 'ambiguous', candidates: hits.slice(0, MAX_CANDIDATES).map((r) => ({ id: r.id, title: r.title, when_fr: scheduleFr(r, tz) })) };
}

const pauseInput = targetInput.extend({ resume: z.boolean().optional().describe('Vrai : reprendre une automatisation en pause.') });
type PauseInput = z.infer<typeof pauseInput>;
interface PauseOutput {
  id: string;
  state: AutomationRow['state'];
  [BEFORE]?: AutomationRow['state'];
}

export function automationPauseTool(deps: ToolDeps): ToolSpec<PauseInput, PauseOutput | Ambiguous> {
  return {
    name: 'automation_pause',
    description: 'Met en pause (ou reprend, resume) une automatisation, désignée par id ou par un mot de son nom (match). Plusieurs correspondances : présente les candidats et demande laquelle.',
    risk: 'read',
    sideEffects: true,
    output: 'trusted',
    input: pauseInput,
    summarize: (i) => `${i.resume ? 'Reprendre' : 'Mettre en pause'} l’automatisation${i.match ? ` ${quote(i.match)}` : ''}`,
    async run(i) {
      const found = target(deps, i);
      if ('error' in found) return found;
      const state = i.resume ? 'active' : 'paused';
      if (!automationsOf(deps).setAutomationState(found.id, state, 'agent')) throw new ToolError('not_found', 'Introuvable.');
      return { id: found.id, state, [BEFORE]: found.state };
    },
    async undo(out) {
      if ('error' in out || out[BEFORE] === undefined) return;
      if (!automationsOf(deps).setAutomationState(out.id, out[BEFORE], 'agent')) throw new ToolError('undo_unavailable', 'Annulation impossible.');
    },
  };
}

interface DeleteOutput {
  id: string;
}

export function automationDeleteTool(deps: ToolDeps): ToolSpec<TargetInput, DeleteOutput | Ambiguous> {
  return {
    name: 'automation_delete',
    description:
      'Supprime une automatisation (annulable), désignée par id ou par un mot de son nom (match). Pour la modifier : supprimer puis en programmer une nouvelle. Plusieurs correspondances : présente les candidats et demande laquelle.',
    risk: 'read',
    sideEffects: true,
    output: 'trusted',
    input: targetInput,
    summarize: (i) => `Supprimer l’automatisation${i.match ? ` ${quote(i.match)}` : ''}`,
    async run(i) {
      const found = target(deps, i);
      if ('error' in found) return found;
      if (!automationsOf(deps).removeAutomation(found.id, 'agent')) throw new ToolError('not_found', 'Introuvable.');
      return { id: found.id };
    },
    // A send grant bound to it is not restored: the owner approves again.
    async undo(out) {
      if ('error' in out) return;
      let ok: boolean;
      try {
        ok = automationsOf(deps).restoreAutomation(out.id, 'agent');
      } catch (e) {
        if (e instanceof TooManyAutomationsError) throw new ToolError('too_many', 'Trop d’automatisations ; supprimez-en une d’abord.');
        throw e;
      }
      if (!ok) throw new ToolError('undo_unavailable', 'Annulation impossible.');
    },
  };
}
