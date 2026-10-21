import type { ImportanceCategory } from '@ifa/protocol';
import { z } from 'zod';
import type { Db } from '../../db/open.js';
import { sourcePolicy } from '../../legba/sources.js';
import { detectSuspicious } from '../../legba/suspicious.js';
import { wrapUntrusted } from '../../legba/untrusted.js';
import { log } from '../../log.js';
import type { ModelProvider } from '../../models/types.js';
import { recordUsage } from '../../models/usage.js';
import type { SettingsReader } from '../../tools/types.js';
import type { TriageModel } from '../models.js';
import { TRIAGE_PROMPT_FR } from '../phrases.fr.js';
import type { RecapItem } from './types.js';

// Importance of the recap items. External text only enters a tool-less call whose answer is a closed JSON schema:
// the worst an injection can do is mis-categorise its own item.

export type TriagedItem = RecapItem & {
  category: ImportanceCategory;
  important: boolean;
  /** A reminder or task already past due. */
  late?: true;
  /** No model, or no valid answer for it: `other`. */
  untriaged?: true;
};

/** Categories the recap tells about; prospecting, newsletters and chit-chat never are. */
export const IMPORTANT_CATEGORIES: ReadonlySet<ImportanceCategory> = new Set(['client', 'quote', 'invoice', 'proposal', 'awaiting_reply', 'urgent']);

/**
 * Items per source and in all handed to the triage (newest kept): bounds the model calls of one recap (one call per
 * sender at worst; the recap keeps 100 entries anyway).
 */
export const TRIAGE_PER_SOURCE_MAX = 50;
export const TRIAGE_ITEMS_MAX = 100;
const BATCH_MAX = 20;
const ITEM_CHARS_MAX = 600;
const TRIAGE_TIMEOUT_MS = 20_000;
const MAX_OUTPUT_TOKENS = 400;

const MODEL_CATEGORIES = ['client', 'quote', 'invoice', 'proposal', 'awaiting_reply', 'urgent', 'prospecting', 'newsletter', 'chit_chat', 'other'] as const;
const answerSchema = z.object({
  items: z.array(z.object({ id: z.string(), category: z.enum(MODEL_CATEGORIES) })),
});

// --- mute rules --------------------------------------------------------------------------

export interface MuteRule {
  source: string | null;
  senderKey: string | null;
  category: string | null;
}

/** Lower-case, accents removed, whitespace collapsed: « Élodie  MARTIN » → « elodie martin ». */
export const senderKey = (s: string) => s.normalize('NFKD').replace(/\p{M}/gu, '').toLowerCase().replace(/\s+/g, ' ').trim();

/** Every field the rule sets must match; a rule that sets none matches nothing. */
function matches(rule: MuteRule, item: RecapItem): boolean {
  if (rule.source === null && rule.senderKey === null && rule.category === null) return false;
  return (
    (rule.source === null || rule.source === item.sourceId) &&
    (rule.senderKey === null || (item.from !== null && senderKey(item.from) === rule.senderKey)) &&
    (rule.category === null || rule.category === item.category)
  );
}

/** Drops muted items. Before the triage only pre-set categories are known: run it again on the triaged items. */
export function applyRules<T extends RecapItem>(items: T[], rules: readonly MuteRule[]): { kept: T[]; muted: number } {
  const kept = items.filter((i) => !rules.some((r) => matches(r, i)));
  return { kept, muted: items.length - kept.length };
}

// --- triage ------------------------------------------------------------------------------

export interface TriageDeps {
  db: Db;
  settings: SettingsReader;
  /** `pickTriageModel` bound to its deps. */
  pick: (o: { localOnly: boolean }) => Promise<TriageModel | null>;
  /** Usage rows are recorded under `recap:<recapId>`. */
  recapId: string;
  now: () => number;
  signal?: AbortSignal;
  timeoutMs?: number;
}

/** Ifa's own items keep their pre-set category: late or today's reminders and overdue tasks are important. */
function internal(item: RecapItem & { category: ImportanceCategory }, now: number): TriagedItem {
  const late = item.at < now;
  // `job:` items are finished background work (kind `task` too): news, not a task left undone.
  const important = item.category === 'reminder' || (item.category === 'task' && late && item.externalId.startsWith('task:'));
  return { ...item, important, ...(late && (item.category === 'reminder' || item.category === 'task') ? { late: true as const } : {}) };
}

const untriaged = (item: RecapItem): TriagedItem => ({ ...item, category: 'other', important: false, untriaged: true });

/** Newest first per source, then overall; the result keeps the input order. */
function bounded(items: RecapItem[]): RecapItem[] {
  const keep = new Set<RecapItem>();
  const bySource = new Map<string, RecapItem[]>();
  for (const i of items) bySource.set(i.sourceId, [...(bySource.get(i.sourceId) ?? []), i]);
  const candidates = [...bySource.values()].flatMap((list) => [...list].sort((a, b) => b.at - a.at).slice(0, TRIAGE_PER_SOURCE_MAX));
  for (const i of candidates.sort((a, b) => b.at - a.at).slice(0, TRIAGE_ITEMS_MAX)) keep.add(i);
  return items.filter((i) => keep.has(i));
}

const SOURCE_RE = /^[a-z_]{1,32}$/;

/**
 * Batches that each hold one sender's items (same source, same `senderKey`), at most `BATCH_MAX`: an item can only
 * sway the classification of items its own sender wrote. An item without a sender is classified alone.
 */
function senderBatches(items: RecapItem[]): RecapItem[][] {
  const bySender = new Map<string, RecapItem[]>();
  const alone: RecapItem[][] = [];
  for (const i of items) {
    const key = i.from === null ? '' : senderKey(i.from);
    if (key === '') alone.push([i]);
    else bySender.set(`${i.sourceId}\u0000${key}`, [...(bySender.get(`${i.sourceId}\u0000${key}`) ?? []), i]);
  }
  const batches = [...bySender.values()].flatMap((list) =>
    Array.from({ length: Math.ceil(list.length / BATCH_MAX) }, (_, n) => list.slice(n * BATCH_MAX, (n + 1) * BATCH_MAX)),
  );
  return [...batches, ...alone];
}

/**
 * Pre-set categories are kept (decided by category, never by source id); external items are classified per policy
 * group — local-only items never share a call with online ones — and per sender, at most 20 per call. A refused
 * source is dropped.
 */
export async function triage(items: RecapItem[], deps: TriageDeps): Promise<TriagedItem[]> {
  const now = deps.now();
  const out = new Map<RecapItem, TriagedItem>();
  const groups: Record<'local' | 'online', RecapItem[]> = { local: [], online: [] };
  const kept = bounded(items.filter((i) => sourcePolicy(deps.settings, i.sourceId) !== 'refuse'));
  for (const item of kept) {
    if (item.category !== undefined) out.set(item, internal(item as RecapItem & { category: ImportanceCategory }, now));
    else if (detectSuspicious([item.subject ?? '', item.from ?? '', item.text].join('\n')).length > 0) {
      // Looks like an injection: never sent to a model, never told about.
      out.set(item, { ...item, category: 'other', important: false });
    } else groups[sourcePolicy(deps.settings, item.sourceId) === 'local' ? 'local' : 'online'].push(item);
  }
  for (const [group, list] of Object.entries(groups) as ['local' | 'online', RecapItem[]][]) {
    if (list.length === 0) continue;
    const model = await deps.pick({ localOnly: group === 'local' });
    for (const batch of senderBatches(list)) {
      const categories = model ? await classify(batch, model, deps) : null;
      batch.forEach((item, i) => {
        const category = categories?.get(String(i + 1));
        out.set(item, category ? { ...item, category, important: IMPORTANT_CATEGORIES.has(category) } : untriaged(item));
      });
    }
  }
  return kept.map((i) => out.get(i)!);
}

/** One tool-less call; Ifa's item numbers (never an external id) → category. `null`: no valid answer. */
async function classify(batch: RecapItem[], model: TriageModel, deps: TriageDeps): Promise<Map<string, ImportanceCategory> | null> {
  const content = batch
    .map((item, i) => {
      const text = Array.from(item.text).slice(0, ITEM_CHARS_MAX).join('');
      const source = SOURCE_RE.test(item.sourceId) ? item.sourceId : 'recap';
      return `[${i + 1}]\n${wrapUntrusted({ source, content: [item.subject ?? '', item.from ?? '', text].join('\n') }).text}`;
    })
    .join('\n\n');
  const signal = AbortSignal.any([AbortSignal.timeout(deps.timeoutMs ?? TRIAGE_TIMEOUT_MS), ...(deps.signal ? [deps.signal] : [])]);
  let text: string;
  try {
    const res = await model.client.complete({ system: TRIAGE_PROMPT_FR, messages: [{ role: 'user', content }], tools: [], signal, maxOutputTokens: MAX_OUTPUT_TOKENS });
    text = res.text;
    try {
      recordUsage(deps.db, {
        ts: deps.now(),
        turnId: `recap:${deps.recapId}`,
        role: model.role,
        provider: (model.info?.provider ?? 'local') as ModelProvider,
        model: model.client.modelId,
        ...(model.info?.baseUrl ? { baseUrl: model.info.baseUrl } : {}),
        inputTokens: res.usage.inputTokens,
        outputTokens: res.usage.outputTokens,
      });
    } catch (e) {
      log.warn('recap triage usage not recorded:', e instanceof Error ? e.name : 'error');
    }
  } catch (e) {
    // Never the message (it may come from the provider).
    log.warn('recap triage call failed:', e instanceof Error ? e.name : 'error');
    return null;
  }
  const parsed = answerSchema.safeParse(parseJson(text));
  if (!parsed.success) return null;
  const known = new Set(batch.map((_, i) => String(i + 1)));
  const categories = new Map<string, ImportanceCategory>();
  for (const { id, category } of parsed.data.items) if (known.has(id) && !categories.has(id)) categories.set(id, category);
  return categories;
}

/** The outermost `{…}` of the answer (models wrap JSON in fences); undefined if none parses. */
function parseJson(text: string): unknown {
  const from = text.indexOf('{');
  const to = text.lastIndexOf('}');
  if (from < 0 || to < from) return undefined;
  try {
    return JSON.parse(text.slice(from, to + 1));
  } catch {
    return undefined;
  }
}
