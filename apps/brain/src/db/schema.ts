import { sql } from 'drizzle-orm';
import { check, index, integer, primaryKey, real, sqliteTable, text, unique } from 'drizzle-orm/sqlite-core';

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

/**
 * Memories auto recall put into a stored user message, each with its line exactly as written there: forgetting the
 * memory strips that line from the message, so it is never replayed to a model.
 */
export const messageRecalls = sqliteTable(
  'message_recalls',
  {
    messageId: integer('message_id')
      .notNull()
      .references(() => messages.id, { onDelete: 'cascade' }),
    kind: text('kind').notNull(),
    refId: text('ref_id').notNull(),
    line: text('line').notNull(),
  },
  (t) => [primaryKey({ columns: [t.messageId, t.kind, t.refId] }), index('message_recalls_ref_idx').on(t.kind, t.refId)],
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
 * `sends_json`: display copy of a standing send (the grant itself lives in the core); `deleted_at`: soft delete;
 * `on_json`: the event condition of an event automation (then `times_json` is '[]' and it has no schedule).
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
    onJson: text('on_json'),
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

// ---- Memory (step 7). Ids are UUID text unless integer; times are epoch ms. ----

const flag = (name: string) => integer(name, { mode: 'boolean' }).notNull().default(false);

/** One dated thing Ifa lived through (an agent turn, a capture, ...). */
export const episodes = sqliteTable(
  'episodes',
  {
    id: text('id').primaryKey(),
    ts: integer('ts').notNull(),
    endedAt: integer('ended_at').notNull(),
    source: text('source').notNull(),
    conversationId: text('conversation_id'),
    turnId: text('turn_id'),
    firstMessageId: integer('first_message_id'),
    lastMessageId: integer('last_message_id'),
    title: text('title').notNull(),
    content: text('content').notNull(),
    importance: real('importance').notNull(),
    pinned: flag('pinned'),
    /** The owner set the title or importance: extraction never overwrites them. */
    userEdited: flag('user_edited'),
    localOnly: flag('local_only'),
    tainted: flag('tainted'),
    extraction: text('extraction').notNull().default('pending'),
    extractionAttempts: integer('extraction_attempts').notNull().default(0),
    nextAttemptAt: integer('next_attempt_at'),
    forgetAt: integer('forget_at'),
    compactedAt: integer('compacted_at'),
    accessCount: integer('access_count').notNull().default(0),
    lastAccessAt: integer('last_access_at'),
    createdAt: integer('created_at').notNull(),
  },
  (t) => [
    index('episodes_ts_idx').on(t.ts),
    index('episodes_extraction_idx').on(t.extraction, t.nextAttemptAt),
    index('episodes_forget_at_idx').on(t.forgetAt),
    index('episodes_conversation_idx').on(t.conversationId, t.ts),
  ],
);

export const entities = sqliteTable(
  'entities',
  {
    id: text('id').primaryKey(),
    kind: text('kind').notNull(),
    name: text('name').notNull(),
    nameNorm: text('name_norm').notNull(),
    importance: real('importance').notNull(),
    pinned: flag('pinned'),
    userEdited: flag('user_edited'),
    firstSeenAt: integer('first_seen_at').notNull(),
    lastSeenAt: integer('last_seen_at').notNull(),
    mentionCount: integer('mention_count').notNull().default(0),
    localOnly: flag('local_only'),
    tainted: flag('tainted'),
    forgetAt: integer('forget_at'),
    accessCount: integer('access_count').notNull().default(0),
    lastAccessAt: integer('last_access_at'),
    createdAt: integer('created_at').notNull(),
    updatedAt: integer('updated_at').notNull(),
  },
  (t) => [
    index('entities_kind_name_idx').on(t.kind, t.nameNorm),
    index('entities_forget_at_idx').on(t.forgetAt),
    index('entities_last_seen_at_idx').on(t.lastSeenAt),
  ],
);

export const entityAliases = sqliteTable(
  'entity_aliases',
  {
    entityId: text('entity_id')
      .notNull()
      .references(() => entities.id, { onDelete: 'cascade' }),
    alias: text('alias').notNull(),
    aliasNorm: text('alias_norm').notNull(),
  },
  (t) => [primaryKey({ columns: [t.entityId, t.aliasNorm] }), index('entity_aliases_norm_idx').on(t.aliasNorm)],
);

/** Dated triple: subject -> predicate -> object entity or literal value; superseded, never overwritten. */
export const facts = sqliteTable(
  'facts',
  {
    id: text('id').primaryKey(),
    subjectId: text('subject_id')
      .notNull()
      .references(() => entities.id),
    predicate: text('predicate').notNull(),
    objectEntityId: text('object_entity_id').references(() => entities.id),
    objectValue: text('object_value'),
    statement: text('statement').notNull(),
    level: text('level').notNull(),
    exclusive: integer('exclusive', { mode: 'boolean' }).notNull(),
    validFrom: integer('valid_from'),
    validTo: integer('valid_to'),
    recordedAt: integer('recorded_at').notNull(),
    status: text('status').notNull(),
    supersededBy: text('superseded_by'),
    confidence: real('confidence').notNull(),
    importance: real('importance').notNull(),
    pinned: flag('pinned'),
    userEdited: flag('user_edited'),
    localOnly: flag('local_only'),
    tainted: flag('tainted'),
    extractor: text('extractor').notNull(),
    forgetAt: integer('forget_at'),
    accessCount: integer('access_count').notNull().default(0),
    lastAccessAt: integer('last_access_at'),
  },
  (t) => [
    index('facts_subject_idx').on(t.subjectId, t.predicate, t.status),
    index('facts_object_idx').on(t.objectEntityId),
    index('facts_recorded_at_idx').on(t.recordedAt),
    index('facts_forget_at_idx').on(t.forgetAt),
  ],
);

export const factSources = sqliteTable(
  'fact_sources',
  {
    factId: text('fact_id')
      .notNull()
      .references(() => facts.id, { onDelete: 'cascade' }),
    episodeId: text('episode_id')
      .notNull()
      .references(() => episodes.id, { onDelete: 'cascade' }),
  },
  (t) => [primaryKey({ columns: [t.factId, t.episodeId] }), index('fact_sources_episode_idx').on(t.episodeId)],
);

export const episodeEntities = sqliteTable(
  'episode_entities',
  {
    episodeId: text('episode_id')
      .notNull()
      .references(() => episodes.id, { onDelete: 'cascade' }),
    entityId: text('entity_id')
      .notNull()
      .references(() => entities.id, { onDelete: 'cascade' }),
    count: integer('count').notNull().default(1),
  },
  (t) => [primaryKey({ columns: [t.episodeId, t.entityId] }), index('episode_entities_entity_idx').on(t.entityId)],
);

/** Undirected link between two entities, stored once with `a_id < b_id`. */
export const edges = sqliteTable(
  'edges',
  {
    id: integer('id').primaryKey({ autoIncrement: true }),
    aId: text('a_id')
      .notNull()
      .references(() => entities.id, { onDelete: 'cascade' }),
    bId: text('b_id')
      .notNull()
      .references(() => entities.id, { onDelete: 'cascade' }),
    kind: text('kind').notNull().default('co_mention'),
    weight: real('weight').notNull(),
    firstAt: integer('first_at').notNull(),
    lastAt: integer('last_at').notNull(),
  },
  (t) => [
    unique('edges_pair_unique').on(t.aId, t.bId, t.kind),
    index('edges_b_idx').on(t.bId),
    check('edges_order_check', sql`${t.aId} < ${t.bId}`),
  ],
);

export const summaries = sqliteTable(
  'summaries',
  {
    id: text('id').primaryKey(),
    period: text('period').notNull(),
    /** Day key `YYYY-MM-DD` of the period's first day, in the user's time zone. */
    periodStart: text('period_start').notNull(),
    periodEnd: integer('period_end').notNull(),
    content: text('content').notNull(),
    statsJson: text('stats_json').notNull(),
    localOnly: flag('local_only'),
    tainted: flag('tainted'),
    model: text('model'),
    stale: flag('stale'),
    suppressed: flag('suppressed'),
    createdAt: integer('created_at').notNull(),
  },
  (t) => [unique('summaries_period_unique').on(t.period, t.periodStart)],
);

export const summaryEpisodes = sqliteTable(
  'summary_episodes',
  {
    summaryId: text('summary_id')
      .notNull()
      .references(() => summaries.id, { onDelete: 'cascade' }),
    episodeId: text('episode_id')
      .notNull()
      .references(() => episodes.id, { onDelete: 'cascade' }),
  },
  (t) => [primaryKey({ columns: [t.summaryId, t.episodeId] }), index('summary_episodes_episode_idx').on(t.episodeId)],
);

export const mergeCandidates = sqliteTable(
  'merge_candidates',
  {
    id: integer('id').primaryKey({ autoIncrement: true }),
    entityA: text('entity_a')
      .notNull()
      .references(() => entities.id, { onDelete: 'cascade' }),
    entityB: text('entity_b')
      .notNull()
      .references(() => entities.id, { onDelete: 'cascade' }),
    score: real('score').notNull(),
    reason: text('reason').notNull(),
    status: text('status').notNull().default('pending'),
    createdAt: integer('created_at').notNull(),
    resolvedAt: integer('resolved_at'),
  },
  (t) => [
    unique('merge_candidates_pair_unique').on(t.entityA, t.entityB),
    index('merge_candidates_b_idx').on(t.entityB),
    check('merge_candidates_order_check', sql`${t.entityA} < ${t.entityB}`),
  ],
);

/** Foreground app sessions from the core tracker (local-only data). */
export const activity = sqliteTable(
  'activity',
  {
    id: integer('id').primaryKey({ autoIncrement: true }),
    app: text('app').notNull(),
    bundleId: text('bundle_id').notNull(),
    title: text('title'),
    startedAt: integer('started_at').notNull(),
    endedAt: integer('ended_at').notNull(),
  },
  (t) => [index('activity_started_at_idx').on(t.startedAt)],
);

/** One searchable document per memory item; external content of `memory_fts` (0005) and key of the vec0 table. */
export const memoryDocs = sqliteTable(
  'memory_docs',
  {
    id: integer('id').primaryKey({ autoIncrement: true }),
    kind: text('kind').notNull(),
    refId: text('ref_id').notNull(),
    text: text('text').notNull(),
    ts: integer('ts').notNull(),
    localOnly: flag('local_only'),
    tainted: flag('tainted'),
    embedState: text('embed_state').notNull().default('pending'),
  },
  (t) => [
    unique('memory_docs_ref_unique').on(t.kind, t.refId),
    index('memory_docs_embed_state_idx').on(t.embedState),
    index('memory_docs_ts_idx').on(t.ts),
    // The indexer's queue, oldest first.
    index('memory_docs_pending_idx').on(t.ts, t.id).where(sql`embed_state = 'pending'`),
  ],
);

/**
 * Installed third-party modules (« Bô »). `config_json`: what the owner filled in (secret names,
 * never values); `manifest_json`: the approved tools, pinned by hash.
 */
export const modules = sqliteTable(
  'modules',
  {
    id: text('id').primaryKey(),
    kind: text('kind').notNull(),
    name: text('name').notNull(),
    version: text('version').notNull(),
    configJson: text('config_json').notNull(),
    manifestJson: text('manifest_json').notNull(),
    sourcePolicy: text('source_policy').notNull(),
    enabled: flag('enabled'),
    status: text('status').notNull(),
    installedAt: integer('installed_at').notNull(),
    updatedAt: integer('updated_at').notNull(),
  },
  (t) => [
    check('modules_kind_check', sql`${t.kind} IN ('mcp_stdio', 'mcp_http', 'ts')`),
    check('modules_source_policy_check', sql`${t.sourcePolicy} IN ('online', 'local', 'refuse')`),
  ],
);

/**
 * Files the owner dropped on the orb or the band: a reference (the file stays where it is) and its memory episode
 * (`episodes.source = 'file'`, extracted text, tainted). `path` follows the file when Ifa files it away; forgetting
 * the episode forgets the reference too.
 */
export const droppedFiles = sqliteTable(
  'dropped_files',
  {
    id: text('id').primaryKey(),
    path: text('path').notNull(),
    name: text('name').notNull(),
    sha256: text('sha256').notNull(),
    mime: text('mime').notNull(),
    size: integer('size').notNull(),
    addedAt: integer('added_at').notNull(),
    episodeId: text('episode_id').references(() => episodes.id, { onDelete: 'cascade' }),
    localOnly: flag('local_only'),
  },
  (t) => [index('dropped_files_added_at_idx').on(t.addedAt), index('dropped_files_sha256_idx').on(t.sha256)],
);

/**
 * Meeting notes (step 12): the transcript by speaker from the core (untrusted text, bounded), the names the owner
 * gave the speakers, the summary, decisions and action items a tool-less call wrote. The audio never reaches the
 * brain; the core deletes it once this row exists.
 */
export const meetings = sqliteTable(
  'meetings',
  {
    id: text('id').primaryKey(),
    title: text('title'),
    app: text('app'),
    startedAt: integer('started_at').notNull(),
    seconds: real('seconds').notNull(),
    systemState: text('system_state').notNull(),
    voices: text('voices').notNull(),
    speakersJson: text('speakers_json').notNull(),
    /** `{ "p1": "Paul" }`: the owner's names for the speakers. */
    namesJson: text('names_json').notNull().default('{}'),
    linesJson: text('lines_json').notNull(),
    gapsJson: text('gaps_json').notNull(),
    summary: text('summary'),
    decisionsJson: text('decisions_json').notNull().default('[]'),
    /** Action items as the model listed them: `[{ title, owner, due, taskId }]`. */
    tasksJson: text('tasks_json').notNull().default('[]'),
    localOnly: flag('local_only'),
    createdAt: integer('created_at').notNull(),
    /** `pending` until the summary attempt ran to its end: a brain stopped meanwhile resumes it at start. */
    notesState: text('notes_state').notNull().default('done'),
  },
  (t) => [index('meetings_started_at_idx').on(t.startedAt)],
);

/** The memory episodes of a meeting (its transcript, in parts): forgotten with it, rebuilt on a rename. */
export const meetingEpisodes = sqliteTable(
  'meeting_episodes',
  {
    meetingId: text('meeting_id')
      .notNull()
      .references(() => meetings.id, { onDelete: 'cascade' }),
    episodeId: text('episode_id')
      .notNull()
      .references(() => episodes.id, { onDelete: 'cascade' }),
    /** The transcript lines `[lineFrom, lineTo)` the part holds: a rename never rewrites a forgotten part. -1: unknown (before 0014). */
    lineFrom: integer('line_from').notNull().default(-1),
    lineTo: integer('line_to').notNull().default(-1),
  },
  (t) => [primaryKey({ columns: [t.meetingId, t.episodeId] })],
);
