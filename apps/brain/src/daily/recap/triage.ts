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
 * External items per source and in all handed to the model (newest kept): bounds the calls of one recap (one per
 * item). Ifa's own items never count: they cost no call.
 */
export const TRIAGE_PER_SOURCE_MAX = 50;
export const TRIAGE_ITEMS_MAX = 100;
/** Calls in flight at once, and the time all of them may take; what is not reached stays unclassified. */
export const TRIAGE_CONCURRENCY = 4;
export const TRIAGE_BUDGET_MS = 120_000;
const ITEM_CHARS_MAX = 600;
const SUBJECT_CHARS_MAX = 200;
const FROM_CHARS_MAX = 80;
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

/**
 * Every field the rule sets must match; a rule that sets none matches nothing. A category rule never matches an
 * unclassified (or suspicious) item: its `other` is a fallback, not a verdict.
 */
function matches(rule: MuteRule, item: RecapItem & { untriaged?: true }): boolean {
  if (rule.source === null && rule.senderKey === null && rule.category === null) return false;
  return (
    (rule.source === null || rule.source === item.sourceId) &&
    (rule.senderKey === null || (item.from !== null && senderKey(item.from) === rule.senderKey)) &&
    (rule.category === null || (rule.category === item.category && item.untriaged !== true))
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
  /** Per call; default 20 s. */
  timeoutMs?: number;
  /** All calls together; default `TRIAGE_BUDGET_MS`. */
  budgetMs?: number;
}

/** Ifa's own items keep their pre-set category: late or today's reminders and overdue tasks are important. */
function internal(item: RecapItem & { category: ImportanceCategory }, now: number): TriagedItem {
  // An automation that needs the owner, failed or was missed is news; a done one is listed.
  if (item.automation !== undefined) return { ...item, important: item.automation !== 'done' && item.automation !== 'interrupted' };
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
  for (const i of items) {
    const list = bySource.get(i.sourceId);
    if (list) list.push(i);
    else bySource.set(i.sourceId, [i]);
  }
  const candidates = [...bySource.values()].flatMap((list) => [...list].sort((a, b) => b.at - a.at).slice(0, TRIAGE_PER_SOURCE_MAX));
  for (const i of candidates.sort((a, b) => b.at - a.at).slice(0, TRIAGE_ITEMS_MAX)) keep.add(i);
  return items.filter((i) => keep.has(i));
}

const SOURCE_RE = /^[a-z_]{1,32}$/;
const cut = (v: string, max: number) => Array.from(v).slice(0, max).join('');

/**
 * Pre-set categories are kept (decided by category, never by source id); external items are classified one per call
 * (a display name can be forged, so no item ever shares a call with another), per policy group — local-only items
 * only ever reach an offline model — at most 4 calls at once within the overall budget. An online call that fails is
 * retried on the local model. A refused source is dropped.
 */
export async function triage(items: RecapItem[], deps: TriageDeps): Promise<TriagedItem[]> {
  const now = deps.now();
  const out = new Map<RecapItem, TriagedItem>();
  const kept = items.filter((i) => sourcePolicy(deps.settings, i.sourceId) !== 'refuse');
  const toClassify: RecapItem[] = [];
  for (const item of kept) {
    if (item.category !== undefined) out.set(item, internal(item as RecapItem & { category: ImportanceCategory }, now));
    else if (detectSuspicious([item.subject ?? '', item.from ?? '', item.text].join('\n')).length > 0) {
      // Looks like an injection: never sent to a model, never told about, shown as unclassified.
      out.set(item, untriaged(item));
    } else toClassify.push(item);
  }
  const external = bounded(toClassify);
  const sent = new Set(external);
  const signal = AbortSignal.any([AbortSignal.timeout(deps.budgetMs ?? TRIAGE_BUDGET_MS), ...(deps.signal ? [deps.signal] : [])]);
  const local = once(() => deps.pick({ localOnly: true }));
  const online = once(() => deps.pick({ localOnly: false }));
  const queue = [...external];
  const worker = async () => {
    for (let item = queue.shift(); item !== undefined && !signal.aborted; item = queue.shift()) {
      const isLocal = sourcePolicy(deps.settings, item.sourceId) === 'local';
      const first = await (isLocal ? local() : online());
      let category = first ? await classify(item, first, deps, signal) : null;
      // Online failed: the local model may still classify an item allowed online.
      if (category === null && !isLocal && !signal.aborted) {
        const fallback = await local();
        if (fallback && fallback.client !== first?.client) category = await classify(item, fallback, deps, signal);
      }
      if (category) out.set(item, { ...item, category, important: IMPORTANT_CATEGORIES.has(category) });
    }
  };
  await Promise.all(Array.from({ length: Math.min(TRIAGE_CONCURRENCY, external.length) }, worker));
  // Not reached (budget) or not classified: the fallback category.
  return kept.flatMap((i) => (out.has(i) ? [out.get(i)!] : sent.has(i) ? [untriaged(i)] : []));
}

/** The first call's promise, shared. */
const once = <T>(f: () => Promise<T>) => {
  let p: Promise<T> | null = null;
  return () => (p ??= f());
};

/** One tool-less call for one item, numbered by Ifa (never an external id). `null`: no valid answer. */
async function classify(item: RecapItem, model: TriageModel, deps: TriageDeps, budget: AbortSignal): Promise<ImportanceCategory | null> {
  const source = SOURCE_RE.test(item.sourceId) ? item.sourceId : 'recap';
  const fields = [cut(item.subject ?? '', SUBJECT_CHARS_MAX), cut(item.from ?? '', FROM_CHARS_MAX), cut(item.text, ITEM_CHARS_MAX)];
  const content = `[1]\n${wrapUntrusted({ source, content: fields.join('\n') }).text}`;
  const signal = AbortSignal.any([AbortSignal.timeout(deps.timeoutMs ?? TRIAGE_TIMEOUT_MS), budget]);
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
  // Unknown ids (an injected answer) are ignored.
  return parsed.success ? (parsed.data.items.find((i) => i.id === '1')?.category ?? null) : null;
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
