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
