import { z } from 'zod';
import type { ReminderRow } from '../daily/reminders.js';
import { cleanText, type TaskRow } from '../daily/repo.js';
import { ambiguous, assertRoomForReminder, dailyOf, futureInstant, markUnsafe, pick, restoreWithinCap, timeZoneOf, whenFr } from './reminders.js';
import { ToolError, type DailyApi, type ToolCtx, type ToolDeps, type ToolSpec } from './types.js';

// Task tools: same Legba footing as the reminder tools (`read` with side effects, undoable).

const MAX_LISTED = 100;
/** Tasks read for a `match` lookup. shortcut: a longer list is matched on its first 1000 only; filter in SQL if needed. */
const SCAN_LIMIT = 1_000;

/** Linked reminder as it was before the task action, and the `updatedAt` the action left (undo, symbol key). */
const LINKED: unique symbol = Symbol('linked');

const quote = (s: string) => `« ${cleanText(s)} »`;

const taskView = (t: TaskRow, tz: string) => ({ id: t.id, title: t.title, due_fr: t.dueAt === null ? null : whenFr(t.dueAt, tz) });

// --- task_add ----------------------------------------------------------------

const addInput = z.object({
  title: z.string().trim().min(1).max(200),
  due: z
    .string()
    .regex(/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}$/)
    .optional()
    .describe('Échéance, heure locale AAAA-MM-JJTHH:mm.'),
  remind: z.boolean().optional().describe('Vrai : crée aussi un rappel à l’échéance.'),
});
type AddInput = z.infer<typeof addInput>;

interface AddOutput {
  id: string;
  reminder_id: string | null;
}

export function taskAddTool(deps: ToolDeps): ToolSpec<AddInput, AddOutput> {
  return {
    name: 'task_add',
    description: 'Ajoute une tâche à la liste de l’utilisateur, avec une échéance facultative et, si demandé, un rappel à cette échéance.',
    risk: 'read',
    sideEffects: true,
    output: 'trusted',
    input: addInput,
    summarize: (i) => `Ajouter la tâche ${quote(i.title)}`,
    async run(i, ctx: ToolCtx) {
      const daily = dailyOf(deps);
      if (i.remind && !i.due) throw new ToolError('missing_due', 'Il faut une échéance pour le rappel.');
      const dueAt = i.due ? futureInstant(i.due, deps) : null;
      const speechUnsafe = ctx.speechUnsafe ?? false;
      if (i.remind) assertRoomForReminder(daily);
      const task = daily.addTask({ title: i.title, dueAt, createdBy: 'agent', speechUnsafe });
      const reminder =
        i.remind && dueAt !== null
          ? daily.createReminder({ title: i.title, at: dueAt, createdBy: 'agent', speechUnsafe, turnId: ctx.turnId, taskId: task.id })
          : null;
      return { id: task.id, reminder_id: reminder?.id ?? null };
    },
    async undo(out) {
      const daily = dailyOf(deps);
      if (out.reminder_id) daily.actOnReminder(out.reminder_id, { action: 'cancel' }, 'agent');
      if (!daily.removeTask(out.id, 'agent')) throw new ToolError('undo_unavailable', 'Annulation impossible.');
    },
  };
}

// --- task_list ---------------------------------------------------------------

const listInput = z.object({ status: z.enum(['open', 'done']).default('open') });
type ListInput = z.infer<typeof listInput>;

export function taskListTool(deps: ToolDeps): ToolSpec<ListInput, unknown> {
  return {
    name: 'task_list',
    description: 'Liste les tâches à faire (open) ou faites (done).',
    risk: 'read',
    sideEffects: false,
    // The owner's own items are speakable; a row written during a tainted turn marks the output (`markUnsafe`).
    output: 'trusted',
    source: 'ifa',
    input: listInput,
    summarize: () => 'Lire les tâches',
    async run(i) {
      const tz = timeZoneOf(deps);
      const rows = dailyOf(deps).listTasks(i.status, MAX_LISTED);
      return markUnsafe({ items: rows.map((t) => taskView(t, tz)) }, rows);
    },
  };
}

// --- task_done / task_remove ---------------------------------------------------

const targetInput = z.object({
  id: z.string().min(1).max(64).optional(),
  match: z.string().trim().min(1).max(100).optional().describe('Mot du titre, si l’identifiant est inconnu.'),
});
type TargetInput = z.infer<typeof targetInput>;

interface TaskOutput {
  id: string;
  /** Status before the change, for undo. */
  was: 'open' | 'done';
  [LINKED]?: { before: ReminderRow; afterAt: number };
}

/** A done or removed task silences its reminder; the snapshot lets undo bring it back. */
function stopLinked(daily: DailyApi, taskId: string): TaskOutput[typeof LINKED] {
  const before = daily.reminderForTask(taskId);
  const after = before && daily.actOnReminder(before.id, { action: 'cancel' }, 'agent');
  return before && after ? { before, afterAt: after.updatedAt } : undefined;
}

function restoreLinked(daily: DailyApi, out: TaskOutput): void {
  const linked = out[LINKED];
  if (linked && !restoreWithinCap(daily, linked.before, linked.afterAt)) {
    throw new ToolError('undo_unavailable', 'Le rappel lié a changé depuis ; la tâche est rétablie.');
  }
}

function targetTask(deps: ToolDeps, i: TargetInput, status: 'open' | 'all'): TaskRow | TaskRow[] {
  if (i.id === undefined && i.match === undefined) throw new ToolError('missing_target', 'Précisez la tâche (id ou mot du titre).');
  return pick(dailyOf(deps).listTasks(status, SCAN_LIMIT), i);
}

export function taskDoneTool(deps: ToolDeps): ToolSpec<TargetInput, TaskOutput | ReturnType<typeof ambiguous>> {
  return {
    name: 'task_done',
    description: 'Marque une tâche comme faite, désignée par id ou par un mot de son titre (match). Plusieurs correspondances : présente les candidats et demande lequel.',
    risk: 'read',
    sideEffects: true,
    output: 'trusted',
    input: targetInput,
    summarize: (i) => `Marquer la tâche${i.match ? ` ${quote(i.match)}` : ''} comme faite`,
    async run(i) {
      const daily = dailyOf(deps);
      const found = targetTask(deps, i, 'open');
      if (Array.isArray(found)) return ambiguous(found, (t) => taskView(t, timeZoneOf(deps)));
      // A status change writes no text: the task keeps its speech flag.
      if (!daily.updateTask(found.id, { status: 'done' }, 'agent')) throw new ToolError('not_found', 'Introuvable.');
      return { id: found.id, was: 'open', [LINKED]: stopLinked(daily, found.id) };
    },
    async undo(out) {
      if ('error' in out) return;
      const daily = dailyOf(deps);
      if (!daily.updateTask(out.id, { status: 'open' }, 'agent')) throw new ToolError('undo_unavailable', 'Annulation impossible.');
      restoreLinked(daily, out);
    },
  };
}

export function taskRemoveTool(deps: ToolDeps): ToolSpec<TargetInput, TaskOutput | ReturnType<typeof ambiguous>> {
  return {
    name: 'task_remove',
    description: 'Supprime une tâche (annulable), désignée par id ou par un mot de son titre (match). Plusieurs correspondances : présente les candidats et demande lequel.',
    risk: 'read',
    sideEffects: true,
    output: 'trusted',
    input: targetInput,
    summarize: (i) => `Supprimer la tâche${i.match ? ` ${quote(i.match)}` : ''}`,
    async run(i) {
      const daily = dailyOf(deps);
      const found = targetTask(deps, i, 'all');
      if (Array.isArray(found)) return ambiguous(found, (t) => taskView(t, timeZoneOf(deps)));
      if (!daily.removeTask(found.id, 'agent')) throw new ToolError('not_found', 'Introuvable.');
      return { id: found.id, was: found.status === 'done' ? 'done' : 'open', [LINKED]: stopLinked(daily, found.id) };
    },
    async undo(out) {
      if ('error' in out) return;
      const daily = dailyOf(deps);
      if (!daily.restoreTask(out.id, out.was, 'agent')) throw new ToolError('undo_unavailable', 'Annulation impossible.');
      restoreLinked(daily, out);
    },
  };
}
