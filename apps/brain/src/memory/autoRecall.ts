import type { MemoryHit } from '@ifa/protocol';
import { SOUVENIRS_LABEL_FR } from '../agent/prompts.fr.js';
import type { Db } from '../db/open.js';
import { wrapUntrusted } from '../legba/untrusted.js';
import { log } from '../log.js';
import type { SettingsReader } from '../tools/types.js';
import type { Embedder } from './embedding/embedder.js';
import { recall } from './recall.js';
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
// shortcut: same floor as memory_search, fixed on the test embedder; tune on the real models with the Task 20 bench.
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

export interface AutoRecallBlock {
  /** Label then one `wrapUntrusted` block, one line per memory. */
  text: string;
  /** A local-only memory is in it (never for an online target): what the model draws from it stays local. */
  localOnly: boolean;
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
 * superseded facts; no access is recorded (no decay reset). The embedder is used only if already loaded, and
 * the whole call gives up after `AUTO_RECALL_TIMEOUT_MS`.
 */
export async function autoRecall(text: string, target: { online: boolean }, deps: AutoRecallDeps): Promise<AutoRecallBlock | null> {
  const s = readMemorySettings(deps.settings);
  if (!s.autoRecall || text.trim().length < 3) return null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<null>((resolve) => {
    timer = setTimeout(() => resolve(null), AUTO_RECALL_TIMEOUT_MS);
  });
  try {
    // shortcut: a timeout gives nothing, not the words-only result; run FTS first if slow embeddings starve recall.
    const res = await Promise.race([
      recall(
        {
          query: text,
          kinds: ['fact', 'entity', 'summary', 'episode'],
          limit: 2 * s.autoRecallMaxItems,
          excludeTainted: true,
          excludeLocalOnly: target.online,
          minSimilarity: AUTO_RECALL_MIN_SIMILARITY,
        },
        {
          db: deps.db,
          index: deps.index,
          embedder: deps.embedder?.state() === 'ready' ? deps.embedder : null,
          now: deps.now,
          timeZone: deps.timeZone,
        },
      ),
      timeout,
    ]);
    if (!res) return null;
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
    for (const h of res.hits) {
      if (kept.length >= s.autoRecallMaxItems) break;
      if (h.tainted || (target.online && h.localOnly) || h.score < AUTO_RECALL_MIN_SCORE) continue;
      if (h.kind === 'fact' && !active.has(h.id)) continue;
      const next = line(h, deps.timeZone);
      // A memory that does not fit whole is skipped, never cut.
      if (render([...lines, next]).length > budget) continue;
      lines.push(next);
      kept.push(h);
    }
    return lines.length ? { text: render(lines), localOnly: kept.some((h) => h.localOnly) } : null;
  } catch (e) {
    log.warn('memory.auto_recall.failed', { error: e instanceof Error ? e.name : 'unknown' });
    return null;
  } finally {
    clearTimeout(timer);
  }
}
