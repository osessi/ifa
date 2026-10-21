import { index, integer, real, sqliteTable, text } from 'drizzle-orm/sqlite-core';

export const settings = sqliteTable('settings', {
  key: text('key').primaryKey(),
  valueJson: text('value_json').notNull(),
  updatedAt: integer('updated_at').notNull(),
});

export const auditLog = sqliteTable('audit_log', {
  id: integer('id').primaryKey({ autoIncrement: true }),
  ts: integer('ts').notNull(),
  actor: text('actor').notNull(),
  action: text('action').notNull(),
  payloadJson: text('payload_json').notNull(),
  prevHash: text('prev_hash').notNull(),
  hash: text('hash').notNull(),
});

/** `last_at` indexé : la conversation la plus récente est reprise sans parcourir la table. */
export const conversations = sqliteTable(
  'conversations',
  {
    id: text('id').primaryKey(),
    startedAt: integer('started_at').notNull(),
    lastAt: integer('last_at').notNull(),
    trigger: text('trigger').notNull(),
  },
  (t) => [index('conversations_last_at_idx').on(t.lastAt)],
);

/**
 * `tainted` / `local_only` : drapeaux du tour (`TurnTaint`) au moment où le message est écrit ;
 * relus avec l'historique pour amorcer le tour suivant (`TurnTaint.fromHistory`).
 */
export const messages = sqliteTable(
  'messages',
  {
    id: integer('id').primaryKey({ autoIncrement: true }),
    conversationId: text('conversation_id')
      .notNull()
      .references(() => conversations.id),
    ts: integer('ts').notNull(),
    role: text('role').notNull(),
    contentJson: text('content_json').notNull(),
    tainted: integer('tainted', { mode: 'boolean' }).notNull().default(false),
    localOnly: integer('local_only', { mode: 'boolean' }).notNull().default(false),
    speechUnsafe: integer('speech_unsafe', { mode: 'boolean' }).notNull().default(false),
  },
  // Derniers messages d'une conversation (`recentHistory`).
  (t) => [index('messages_conversation_idx').on(t.conversationId, t.id)],
);

/** Consommation des modèles, un enregistrement par appel ; `cost_usd` nul si le prix est inconnu. */
export const modelUsage = sqliteTable('model_usage', {
  id: integer('id').primaryKey({ autoIncrement: true }),
  ts: integer('ts').notNull(),
  turnId: text('turn_id').notNull(),
  role: text('role').notNull(),
  provider: text('provider').notNull(),
  model: text('model').notNull(),
  inputTokens: integer('input_tokens').notNull(),
  outputTokens: integer('output_tokens').notNull(),
  costUsd: real('cost_usd'),
});

// --- Daily life (step 6). Titles, notes and bodies are user or external data: stored here only, never in audit or logs.

/**
 * `local_time`: wall-clock anchor 'YYYY-MM-DDTHH:mm' (for recurring reminders, the first occurrence);
 * `tz`: the zone `due_at` was computed in; `last_fired_date`: local date of the last rung or done occurrence,
 * so a westward zone change never rings the same local date twice.
 */
export const reminders = sqliteTable(
  'reminders',
  {
    id: text('id').primaryKey(),
    title: text('title').notNull(),
    createdAt: integer('created_at').notNull(),
    updatedAt: integer('updated_at').notNull(),
    dueAt: integer('due_at').notNull(),
    localTime: text('local_time').notNull(),
    tz: text('tz').notNull(),
    recurrenceJson: text('recurrence_json'),
    prealertMin: integer('prealert_min').notNull(),
    channel: text('channel').notNull(),
    state: text('state').notNull(),
    repeats: integer('repeats').notNull().default(0),
    nextFireAt: integer('next_fire_at'),
    late: integer('late', { mode: 'boolean' }).notNull().default(false),
    speechUnsafe: integer('speech_unsafe', { mode: 'boolean' }).notNull().default(false),
    createdBy: text('created_by').notNull(),
    turnId: text('turn_id'),
    taskId: text('task_id'),
    lastFiredDate: text('last_fired_date'),
  },
  (t) => [index('reminders_next_fire_at_idx').on(t.nextFireAt)],
);

export const tasks = sqliteTable('tasks', {
  id: text('id').primaryKey(),
  title: text('title').notNull(),
  notes: text('notes'),
  dueAt: integer('due_at'),
  status: text('status').notNull(),
  createdAt: integer('created_at').notNull(),
  updatedAt: integer('updated_at').notNull(),
  doneAt: integer('done_at'),
  createdBy: text('created_by').notNull(),
  speechUnsafe: integer('speech_unsafe', { mode: 'boolean' }).notNull().default(false),
});

export const notices = sqliteTable('notices', {
  id: text('id').primaryKey(),
  source: text('source').notNull(),
  at: integer('at').notNull(),
  importance: text('importance').notNull(),
  title: text('title').notNull(),
  body: text('body'),
  sender: text('sender'),
  speechUnsafe: integer('speech_unsafe', { mode: 'boolean' }).notNull().default(true),
  routed: text('routed').notNull(),
  recapId: text('recap_id'),
});

export const rules = sqliteTable('rules', {
  id: integer('id').primaryKey({ autoIncrement: true }),
  kind: text('kind').notNull(),
  source: text('source'),
  senderKey: text('sender_key'),
  category: text('category'),
  createdAt: integer('created_at').notNull(),
  origin: text('origin').notNull(),
});

export const recaps = sqliteTable('recaps', {
  id: text('id').primaryKey(),
  createdAt: integer('created_at').notNull(),
  since: integer('since').notNull(),
  until: integer('until').notNull(),
  json: text('json').notNull(),
  spoken: text('spoken').notNull(),
});

export const sessions = sqliteTable('sessions', {
  id: integer('id').primaryKey({ autoIncrement: true }),
  startedAt: integer('started_at').notNull(),
  reason: text('reason').notNull(),
  endedAt: integer('ended_at'),
});

/**
 * Automations (instructions the owner scheduled). `instruction`: the owner's own words, verbatim; `times_json`: sorted
 * 'HH:mm' list; `date`: one-off day or first day of a repeat; `next_run_at`: next scheduled run (null: none left);
 * `sends_json`: display copy of a standing send (the grant itself lives in the core); `deleted_at`: soft delete.
 */
export const automations = sqliteTable(
  'automations',
  {
    id: text('id').primaryKey(),
    title: text('title').notNull(),
    instruction: text('instruction').notNull(),
    timesJson: text('times_json').notNull(),
    date: text('date'),
    recurrenceJson: text('recurrence_json'),
    tz: text('tz').notNull(),
    state: text('state').notNull(),
    nextRunAt: integer('next_run_at'),
    createdAt: integer('created_at').notNull(),
    updatedAt: integer('updated_at').notNull(),
    turnId: text('turn_id'),
    sendsJson: text('sends_json'),
    deletedAt: integer('deleted_at'),
  },
  (t) => [index('automations_next_run_at_idx').on(t.nextRunAt)],
);

/**
 * One row per scheduled run: `queued`/`running` while pending, then a final `AutomationRunStatus`. `result`: the run's
 * final reply (≤ 4000 characters, shown only); `local_only`: the turn touched a local-only source, so the recap never
 * sends the result online.
 */
export const automationRuns = sqliteTable(
  'automation_runs',
  {
    id: text('id').primaryKey(),
    automationId: text('automation_id').notNull(),
    scheduledAt: integer('scheduled_at').notNull(),
    startedAt: integer('started_at'),
    endedAt: integer('ended_at'),
    status: text('status').notNull(),
    result: text('result'),
    speechUnsafe: integer('speech_unsafe', { mode: 'boolean' }).notNull().default(false),
    localOnly: integer('local_only', { mode: 'boolean' }).notNull().default(false),
    conversationId: text('conversation_id'),
    recapId: text('recap_id'),
  },
  (t) => [index('automation_runs_automation_idx').on(t.automationId, t.scheduledAt)],
);
