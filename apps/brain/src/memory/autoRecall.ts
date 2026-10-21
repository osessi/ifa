import type { MemoryHit, MemoryItemKind } from '@ifa/protocol';
import { SOUVENIRS_LABEL_FR } from '../agent/prompts.fr.js';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { detectSuspicious, type SuspiciousPattern } from '../legba/suspicious.js';
import { wrapUntrusted } from '../legba/untrusted.js';
import { log } from '../log.js';
import type { SettingsReader } from '../tools/types.js';
import type { Embedder } from './embedding/embedder.js';
import { recall, type RecallQuery } from './recall.js';
import { readMemorySettings } from './settings.js';
import { dayKey } from './summaries.js';
import type { VectorIndex } from './vectors.js';

/** Characters of the whole block (label included), by target. */
export const AUTO_RECALL_BUDGET_CHARS = { local: 1_200, online: 2_400 } as const;
/** Auto recall never delays a request longer than this. */
export const AUTO_RECALL_TIMEOUT_MS = 300;
/**
 * Recall scores are RRF (1/61 for a best-ranked match in one list) × importance (0.5–1) × fact confidence (0.5–1):
 * a best-ranked match at average weights is about 0.011. Below 0.005 are graph-expansion tails and decayed, low-ranked items.
 */
export const AUTO_RECALL_MIN_SCORE = 0.005;
// shortcut: one floor for every model. Measured (docs/spikes/2026-10-memory.md): Granite puts paraphrases at
// 0.43+ and unrelated text at ~0.47, so 0.3 drops nothing and no single value splits them; a per-model floor
// in the embedding table is the upgrade once Qwen3-Embedding is measured on Apple Silicon.
/** Vector-only matches below this cosine similarity are noise. */
export const AUTO_RECALL_MIN_SIMILARITY = 0.3;

export interface AutoRecallDeps {
  db: Db;
  index: VectorIndex | null;
  embedder: Embedder | null;
  settings: SettingsReader;
  now: Date;
  timeZone: string;
}

export interface AutoRecallTarget {
  online: boolean;
  /** For the audit of a dropped suspicious memory. */
  turnId?: string;
  /** The agent's tool names: a memory naming one is suspicious. */
  toolNames?: readonly string[];
}

export interface AutoRecallBlock {
  /** Label then one `wrapUntrusted` block, one line per memory. */
  text: string;
  /** A local-only memory is in it (never for an online target): what the model draws from it stays local. */
  localOnly: boolean;
  /** Each memory and its line exactly as it appears in `text` (a forget strips it from stored messages). */
  items: { kind: MemoryItemKind; id: string; line: string }[];
}

function line(h: MemoryHit, tz: string): string {
  const text = h.text.replace(/\s+/g, ' ').trim();
  const since = h.validFrom !== null ? ` (depuis ${dayKey(h.validFrom, tz)})` : '';
  const until = h.validTo !== null ? ` (jusqu’au ${dayKey(h.validTo, tz)})` : '';
  return `- [${dayKey(h.ts, tz)}] ${text}${since}${until}`;
}

const render = (lines: string[]) =>
  `${SOUVENIRS_LABEL_FR}\n${wrapUntrusted({ source: 'memory', content: lines.join('\n') }).text}`;

/**
 * Memories that may help with `text`, for the user message of a model call; `null` when off, the text is too
 * short or nothing relevant is found. Never tainted items, never local-only ones for an online target, never
 * superseded facts, never a memory that looks like an injection (dropped and audited, kind only); no access is
 * recorded (no decay reset). The embedder is used only if already loaded; past `AUTO_RECALL_TIMEOUT_MS` the
 * words-only result is used.
 */
export async function autoRecall(text: string, target: AutoRecallTarget, deps: AutoRecallDeps): Promise<AutoRecallBlock | null> {
  const s = readMemorySettings(deps.settings);
  if (!s.autoRecall || text.trim().length < 3) return null;
  const query: RecallQuery = {
    query: text,
    kinds: ['fact', 'entity', 'summary', 'episode'],
    limit: 2 * s.autoRecallMaxItems,
    excludeTainted: true,
    excludeLocalOnly: target.online,
    minSimilarity: AUTO_RECALL_MIN_SIMILARITY,
    minScore: AUTO_RECALL_MIN_SCORE,
  };
  const base = { db: deps.db, index: deps.index, now: deps.now, timeZone: deps.timeZone };
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<null>((resolve) => {
    timer = setTimeout(() => resolve(null), AUTO_RECALL_TIMEOUT_MS);
  });
  try {
    const embedder = deps.embedder?.state() === 'ready' ? deps.embedder : null;
    // Too slow (the embedder): words only, synchronous and bounded by the term cap and the limit.
    const res =
      (await Promise.race([recall(query, { ...base, embedder }), timeout])) ?? (await recall(query, { ...base, embedder: null }));
    const factIds = res.hits.filter((h) => h.kind === 'fact').map((h) => h.id);
    // With a time phrase recall also returns facts valid back then; only current ones help here.
    const active = new Set(
      factIds.length
        ? (
            deps.db.raw
              .prepare("SELECT id FROM facts WHERE id IN (SELECT value FROM json_each(?)) AND status = 'active'")
              .all(JSON.stringify(factIds)) as { id: string }[]
          ).map((r) => r.id)
        : [],
    );
    const budget = target.online ? AUTO_RECALL_BUDGET_CHARS.online : AUTO_RECALL_BUDGET_CHARS.local;
    const kept: MemoryHit[] = [];
    const lines: string[] = [];
    const suspicious = new Set<SuspiciousPattern>();
    for (const h of res.hits) {
      if (kept.length >= s.autoRecallMaxItems) break;
      if (h.tainted || (target.online && h.localOnly)) continue;
      if (h.kind === 'fact' && !active.has(h.id)) continue;
      const next = line(h, deps.timeZone);
      // Untainted is not proof of harmless: the owner may have pasted an injection into a conversation.
      const patterns = detectSuspicious(next, target.toolNames ?? []);
      if (patterns.length > 0) {
        for (const p of patterns) suspicious.add(p);
        continue;
      }
      // A memory that does not fit whole is skipped, never cut.
      if (render([...lines, next]).length > budget) continue;
      lines.push(next);
      kept.push(h);
    }
    if (suspicious.size > 0) {
      appendAudit(deps.db, {
        actor: 'legba',
        action: 'legba.suspicious',
        payload: { ...(target.turnId ? { turnId: target.turnId } : {}), source: 'memory', patterns: [...suspicious] },
      });
    }
    if (!lines.length) return null;
    const rendered = render(lines);
    // Neutralising never adds a line break: the block's inner lines are the memories, in order.
    const inner = rendered.split('\n').slice(2, -1);
    return {
      text: rendered,
      localOnly: kept.some((h) => h.localOnly),
      items: kept.map((h, i) => ({ kind: h.kind, id: h.id, line: inner[i]! })),
    };
  } catch (e) {
    log.warn('memory.auto_recall.failed', { error: e instanceof Error ? e.name : 'unknown' });
    return null;
  } finally {
    clearTimeout(timer);
  }
}
