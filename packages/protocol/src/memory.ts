import { z } from 'zod';

/** Memory (step 7): records, recall hits, forget targets, graph projection, activity sessions. */

export const ENTITY_KINDS = [
  'person',
  'organization',
  'project',
  'topic',
  'place',
  'file',
  'site',
  'app',
  'event',
  'other',
] as const;
export const entityKindSchema = z.enum(ENTITY_KINDS);
export type EntityKind = z.infer<typeof entityKindSchema>;

export const memoryItemKindSchema = z.enum(['episode', 'fact', 'entity', 'summary']);
export type MemoryItemKind = z.infer<typeof memoryItemKindSchema>;
export const episodeSourceSchema = z.enum(['conversation', 'remember', 'capture', 'recap', 'file', 'meeting']);
export type EpisodeSource = z.infer<typeof episodeSourceSchema>;
export const factLevelSchema = z.enum(['semantic', 'procedural']);
export type FactLevel = z.infer<typeof factLevelSchema>;
export const factStatusSchema = z.enum(['active', 'superseded']);
export type FactStatus = z.infer<typeof factStatusSchema>;

const id = z.string().min(1).max(200);
const ms = z.number().int();
const count = z.number().int().nonnegative();
const unit = z.number().min(0).max(1);

export const episodeRecordSchema = z.object({
  kind: z.literal('episode'),
  id: z.string(),
  ts: ms,
  endedAt: ms,
  source: episodeSourceSchema,
  title: z.string(),
  content: z.string(),
  importance: z.number(),
  effectiveImportance: z.number(),
  pinned: z.boolean(),
  localOnly: z.boolean(),
  tainted: z.boolean(),
  extraction: z.enum(['pending', 'waiting_local', 'done', 'failed', 'skipped']),
  conversationId: z.string().nullable(),
  compacted: z.boolean(),
});
export type EpisodeRecord = z.infer<typeof episodeRecordSchema>;

export const factRecordSchema = z.object({
  kind: z.literal('fact'),
  id: z.string(),
  subjectId: z.string(),
  subjectName: z.string(),
  predicate: z.string(),
  objectId: z.string().nullable(),
  objectName: z.string().nullable(),
  value: z.string().nullable(),
  statement: z.string(),
  level: factLevelSchema,
  exclusive: z.boolean(),
  validFrom: ms.nullable(),
  validTo: ms.nullable(),
  recordedAt: ms,
  status: factStatusSchema,
  confidence: z.number(),
  importance: z.number(),
  effectiveImportance: z.number(),
  pinned: z.boolean(),
  userEdited: z.boolean(),
  localOnly: z.boolean(),
  tainted: z.boolean(),
  sourceEpisodeIds: z.array(z.string()),
});
export type FactRecord = z.infer<typeof factRecordSchema>;

export const entityRecordSchema = z.object({
  kind: z.literal('entity'),
  id: z.string(),
  entityKind: entityKindSchema,
  name: z.string(),
  aliases: z.array(z.string()),
  firstSeenAt: ms,
  lastSeenAt: ms,
  mentionCount: count,
  importance: z.number(),
  effectiveImportance: z.number(),
  pinned: z.boolean(),
  localOnly: z.boolean(),
});
export type EntityRecord = z.infer<typeof entityRecordSchema>;

const isoDay = z.string().regex(/^\d{4}-\d{2}-\d{2}$/);

export const summaryRecordSchema = z.object({
  kind: z.literal('summary'),
  id: z.string(),
  period: z.enum(['day', 'week']),
  periodStart: isoDay,
  periodEnd: isoDay,
  content: z.string(),
  stats: z.object({
    conversations: count,
    newFacts: count,
    activity: z.array(z.object({ app: z.string(), minutes: z.number().nonnegative() })),
  }),
  localOnly: z.boolean(),
  model: z.string().nullable(),
  createdAt: ms,
});
export type SummaryRecord = z.infer<typeof summaryRecordSchema>;

export const memoryRecordSchema = z.discriminatedUnion('kind', [
  episodeRecordSchema,
  factRecordSchema,
  entityRecordSchema,
  summaryRecordSchema,
]);
export type MemoryRecord = z.infer<typeof memoryRecordSchema>;

export const memoryHitSchema = z.object({
  kind: memoryItemKindSchema,
  id: z.string(),
  text: z.string(),
  ts: ms,
  validFrom: ms.nullable(),
  validTo: ms.nullable(),
  confidence: z.number().nullable(),
  score: z.number(),
  localOnly: z.boolean(),
  tainted: z.boolean(),
  episodeIds: z.array(z.string()),
});
export type MemoryHit = z.infer<typeof memoryHitSchema>;

export const forgetTargetSchema = z.union([
  z.object({ kind: memoryItemKindSchema, id }).strict(),
  z
    .object({ kind: z.literal('activity'), from: ms.nonnegative(), to: ms.nonnegative() })
    .strict()
    .refine((t) => t.from < t.to, { message: 'expected from < to' }),
]);
export type ForgetTarget = z.infer<typeof forgetTargetSchema>;

export const forgetReportSchema = z.object({
  episodes: count,
  facts: count,
  entities: count,
  summaries: count,
  messages: count,
  documents: count,
  vectors: count,
  activity: count,
});
export type ForgetReport = z.infer<typeof forgetReportSchema>;

// Graph projection rendered by step 8 (Aido-Hwedo).
export const graphNodeIdSchema = z.string().regex(/^(entity|episode|summary):[A-Za-z0-9-]{1,64}$/);
export const graphNodeSchema = z.object({
  id: graphNodeIdSchema,
  kind: z.enum(['entity', 'episode', 'summary']),
  subkind: z.union([entityKindSchema, episodeSourceSchema, z.enum(['day', 'week'])]),
  label: z.string().max(120),
  firstAt: ms,
  lastAt: ms,
  /** Effective (decayed) importance. */
  importance: unit,
  pinned: z.boolean(),
  localOnly: z.boolean(),
});
export type GraphNode = z.infer<typeof graphNodeSchema>;

export const graphEdgeSchema = z.object({
  id: z.string(),
  kind: z.enum(['fact', 'mention', 'co_mention', 'summarizes']),
  source: z.string(),
  target: z.string(),
  /** Predicate of a fact edge. */
  label: z.string().nullable(),
  weight: z.number(),
  firstAt: ms,
  lastAt: ms,
  validFrom: ms.nullable(),
  validTo: ms.nullable(),
  factId: z.string().nullable(),
});
export type GraphEdge = z.infer<typeof graphEdgeSchema>;

export const activitySessionSchema = z
  .object({
    app: z.string().min(1).max(128),
    bundleId: z.string().max(255),
    title: z.string().min(1).max(300).nullable(),
    start: ms.nonnegative(),
    end: ms.nonnegative(),
  })
  .strict()
  .refine((s) => s.end > s.start, { message: 'expected end > start' });
export type ActivitySession = z.infer<typeof activitySessionSchema>;

// --- RPC params (core -> brain) ---

const range = { from: ms.optional(), to: ms.optional() };

export const memorySearchParamsSchema = z
  .object({
    query: z.string().max(500),
    ...range,
    when: z.string().min(1).max(100).optional(),
    kinds: z.array(memoryItemKindSchema).max(4).optional(),
    limit: z.number().int().min(1).max(50).optional(),
  })
  .strict();
export type MemorySearchParams = z.infer<typeof memorySearchParamsSchema>;

export const memoryListParamsSchema = z
  .object({
    kind: memoryItemKindSchema,
    cursor: z.string().min(1).max(200).optional(),
    limit: z.number().int().min(1).max(200).optional(),
    ...range,
    entityId: id.optional(),
    includeSuperseded: z.boolean().optional(),
  })
  .strict();
export type MemoryListParams = z.infer<typeof memoryListParamsSchema>;

export const memoryUpdateParamsSchema = z.discriminatedUnion('kind', [
  z
    .object({
      kind: z.literal('fact'),
      id,
      patch: z
        .object({
          statement: z.string().min(1).max(300).optional(),
          validFrom: ms.nullable().optional(),
          validTo: ms.nullable().optional(),
        })
        .strict(),
    })
    .strict(),
  z
    .object({
      kind: z.literal('entity'),
      id,
      patch: z
        .object({
          name: z.string().min(1).max(120).optional(),
          entityKind: entityKindSchema.optional(),
          aliases: z.array(z.string().min(1).max(120)).max(20).optional(),
        })
        .strict(),
    })
    .strict(),
  z
    .object({
      kind: z.literal('episode'),
      id,
      patch: z
        .object({
          title: z.string().min(1).max(120).optional(),
          importance: unit.optional(),
        })
        .strict(),
    })
    .strict(),
]);
export type MemoryUpdateParams = z.infer<typeof memoryUpdateParamsSchema>;

export const memoryGraphParamsSchema = z
  .object({
    ...range,
    minImportance: unit.optional(),
    limit: z.number().int().min(1).max(50000).optional(),
    /** Opaque snapshot cursor; its content is the brain's business. */
    cursor: z.string().min(1).max(200).optional(),
    kinds: z
      .array(z.enum(['entity', 'episode', 'summary']))
      .min(1)
      .max(3)
      .refine((k) => new Set(k).size === k.length, { message: 'duplicate kind' })
      .optional(),
    /** Lookup of these nodes and their incident edges (current state, not a snapshot). */
    ids: z.array(graphNodeIdSchema).min(1).max(500).optional(),
  })
  .strict()
  .refine(
    (p) =>
      p.ids === undefined ||
      (p.cursor === undefined && p.from === undefined && p.to === undefined && p.minImportance === undefined && p.kinds === undefined),
    { message: 'ids excludes cursor, from, to, minImportance and kinds' },
  );
export type MemoryGraphParams = z.infer<typeof memoryGraphParamsSchema>;

export const mergeCandidateSchema = z.object({
  id: z.number().int(),
  a: entityRecordSchema,
  b: entityRecordSchema,
  score: z.number(),
  reason: z.enum(['initials', 'subset', 'similar']),
});
export type MergeCandidate = z.infer<typeof mergeCandidateSchema>;

/** Brain -> core notification: memory items changed (step 8 refreshes the graph). */
export const memoryChangedSchema = z
  .object({
    kinds: z.array(memoryItemKindSchema),
    upserted: z.array(z.string()).max(500),
    deleted: z.array(z.string()).max(500),
    full: z.boolean(),
  })
  .strict();
export type MemoryChanged = z.infer<typeof memoryChangedSchema>;

/**
 * Brain -> core notification: storage is short (free disk under the threshold, or the memory database over its
 * budget). The owner is told first (voice + panel, text from i18n); `condensing`: the extreme case, old episodes
 * are being shortened. `stalled`: condensing freed nothing and has stopped; only the owner can free space.
 * `relieved`: back to normal. Numbers only.
 */
export const memoryPressureSchema = z
  .object({
    state: z.enum(['critical', 'condensing', 'stalled', 'relieved']),
    reason: z.enum(['disk', 'database']).nullable(),
    freeDiskBytes: count,
    dbBytes: count,
    minFreeBytes: count,
    maxDbBytes: count.nullable(),
  })
  .strict();
export type MemoryPressure = z.infer<typeof memoryPressureSchema>;

export const memoryStatsSchema = z.object({
  episodes: count,
  facts: count,
  entities: count,
  summaries: count,
  pendingExtraction: count,
  waitingLocal: count,
  documents: count,
  vectors: count,
  embeddingModel: z.string().nullable(),
  embeddingState: z.enum(['absent', 'idle', 'loading', 'ready']),
  mode: z.enum(['hybrid', 'fts_only']),
  dbBytes: count,
  /** Last 90 days. */
  storageHistory: z.array(z.object({ day: isoDay, bytes: count })),
  /** Storage pressure as last reported (`null`: none), so a window opened later shows it. */
  pressure: memoryPressureSchema.nullable(),
});
export type MemoryStats = z.infer<typeof memoryStatsSchema>;
