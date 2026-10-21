import type { EntityKind } from '@ifa/protocol';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { detectSuspicious } from '../legba/suspicious.js';
import { log } from '../log.js';
import type { CompleteResult, ModelProvider } from '../models/types.js';
import { recordUsage } from '../models/usage.js';
import { localDayStart } from './dates.js';
import { resolveEntity } from './entities.js';
import { chooseMemoryModel, type MemoryModelEnv } from './models.js';
import { cleanText, normName } from './normalize.js';
import { EXTRACTION_SCHEMA, EXTRACTION_SYSTEM_PROMPT, SAVE_MEMORY_TOOL, extractionMessage, type ExtractionOutput } from './prompts.js';
import type { MemoryStore } from './store.js';

export { EXTRACTION_SCHEMA, type ExtractionOutput };

export interface ExtractDeps {
  db: Db;
  store: MemoryStore;
  env: MemoryModelEnv;
  signal: AbortSignal;
  now: () => number;
  timeZone: string;
}

export interface ExtractResult {
  state: 'done' | 'waiting_local' | 'failed' | 'retry';
  entities: number;
  facts: number;
  dropped: number;
}

const TIMEOUT_MS = { online: 60_000, local: 90_000 } as const;
const MAX_ATTEMPTS = 3;
/** Delay before attempt 2 and 3; the third failure is final. */
const BACKOFF_MIN = [2, 8] as const;
const CONFIDENCE_CAP = { tainted: 0.6, local: 0.8 } as const;
const MIN_DATE = [1900, 1, 1] as const;

const none = (state: ExtractResult['state']): ExtractResult => ({ state, entities: 0, facts: 0, dropped: 0 });

type Fact = ExtractionOutput['facts'][number];
interface Entity {
  name: string;
  kind: EntityKind;
  aliases: string[];
}

/**
 * Episode → entities, mentions and dated facts, through one forced `save_memory` call. Local-only episodes
 * (or `mode = 'local'`) only reach an offline model, else they wait (`waiting_local`). The output must fit
 * `EXTRACTION_SCHEMA` whole; then each item is checked and dropped alone if it is invalid or suspicious.
 * Everything is written in one transaction with the episode's flags.
 */
export async function extractEpisode(id: string, deps: ExtractDeps): Promise<ExtractResult> {
  const { db, store, env, signal, now, timeZone } = deps;
  const ep = store.getEpisode(id);
  if (!ep || ep.forgetAt !== null) throw new Error('extractEpisode: unknown or forgotten episode');
  const flags = { localOnly: ep.localOnly, tainted: ep.tainted };

  const retryLater = (): ExtractResult => {
    const attempt = ep.extractionAttempts + 1;
    if (attempt >= MAX_ATTEMPTS) {
      store.setExtraction(id, 'failed');
      return none('failed');
    }
    store.setExtraction(id, 'pending', { retryAt: now() + BACKOFF_MIN[attempt - 1]! * 60_000 });
    return none('retry');
  };

  const model = await chooseMemoryModel(flags, env);
  if (!model) {
    store.setExtraction(id, 'waiting_local');
    return none('waiting_local');
  }
  const { client, role } = model;

  let res: CompleteResult;
  try {
    res = await client.complete({
      system: EXTRACTION_SYSTEM_PROMPT,
      messages: [{ role: 'user', content: extractionMessage(ep, timeZone, { online: client.online }) }],
      tools: [SAVE_MEMORY_TOOL],
      signal: AbortSignal.any([signal, AbortSignal.timeout(client.online ? TIMEOUT_MS.online : TIMEOUT_MS.local)]),
      maxOutputTokens: 1_500,
    });
  } catch (e) {
    if (signal.aborted) {
      // The user comes first: not the episode's fault, no attempt counted.
      store.setExtraction(id, 'pending');
      return none('retry');
    }
    log.warn('memory extraction failed:', e instanceof Error ? e.name : 'error');
    return retryLater();
  }
  try {
    recordUsage(db, {
      ts: now(),
      turnId: `memory:${id}`,
      role,
      provider: client.provider as ModelProvider,
      model: client.modelId,
      inputTokens: res.usage.inputTokens,
      outputTokens: res.usage.outputTokens,
    });
  } catch (e) {
    log.warn('memory extraction usage not recorded:', e instanceof Error ? e.name : 'error');
  }

  const call = res.toolCalls.find((c) => c.name === 'save_memory' && !c.invalid);
  const parsed = call ? EXTRACTION_SCHEMA.safeParse(call.args) : null;
  if (!parsed?.success) return retryLater();
  const out = parsed.data;

  let dropped = 0;
  let suspicious = 0;
  const isSuspicious = (...texts: (string | undefined)[]) => texts.some((t) => t !== undefined && detectSuspicious(t).length > 0);

  const entities = new Map<string, Entity>();
  for (const e of out.entities) {
    const name = cleanText(e.name, 120);
    if (isSuspicious(e.name, ...(e.aliases ?? []))) suspicious++;
    else if (normName(name) && e.ref !== 'self' && !entities.has(e.ref)) {
      entities.set(e.ref, { name, kind: e.kind, aliases: (e.aliases ?? []).map((a) => cleanText(a, 120)).filter(Boolean) });
      continue;
    }
    dropped++;
  }

  const minT = localDayStart(...MIN_DATE, timeZone)!;
  const maxT = new Date(now()).setUTCFullYear(new Date(now()).getUTCFullYear() + 10);
  /** `null`: no date; `undefined`: invalid. */
  const day = (s: string | undefined): number | null | undefined => {
    if (s === undefined) return null;
    const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(s);
    const t = m ? localDayStart(+m[1]!, +m[2]!, +m[3]!, timeZone) : null;
    return t !== null && t >= minT && t <= maxT ? t : undefined;
  };
  const known = (r: string | undefined) => r === 'self' || (r !== undefined && entities.has(r));
  const cap = Math.min(flags.tainted ? CONFIDENCE_CAP.tainted : 1, client.online ? 1 : CONFIDENCE_CAP.local);

  const facts: (Fact & { from: number | null; to: number | null })[] = [];
  for (const f of out.facts) {
    if (isSuspicious(f.predicate, f.value, f.statement)) {
      suspicious++;
      dropped++;
      continue;
    }
    const from = day(f.validFrom);
    const to = day(f.validTo);
    const ok =
      // Untrusted content never teaches Ifa how to behave.
      !(f.level === 'procedural' && flags.tainted) &&
      known(f.subject) &&
      (f.object === undefined) !== (f.value === undefined) &&
      (f.object === undefined || known(f.object)) &&
      from !== undefined &&
      to !== undefined &&
      (from === null || to === null || from <= to) &&
      cleanText(f.statement, 300) !== '' &&
      (f.value === undefined || cleanText(f.value, 300) !== '');
    if (ok) facts.push({ ...f, from, to, confidence: Math.min(f.confidence, cap) });
    else dropped++;
  }
  const titleOk = !isSuspicious(out.title);
  const title = titleOk ? cleanText(out.title, 120) : '';
  if (!titleOk) {
    suspicious++;
    dropped++;
  }

  const extractor = `${client.online ? 'online' : 'local'}:${client.modelId}`;
  const written = db.raw.transaction(() => {
    // Forgotten while the model was working: write nothing (an undo puts it back in the queue).
    const live = db.raw.prepare('SELECT forget_at AS forgetAt FROM episodes WHERE id = ?').get(id) as
      | { forgetAt: number | null }
      | undefined;
    if (!live || live.forgetAt !== null) return null;
    const ids = new Map<string, string>();
    for (const [ref, e] of entities) ids.set(ref, resolveEntity(store, { ...e, ...flags, at: ep.ts }).id);
    store.addMentions(id, [...ids.values()], ep.ts);
    const idOf = (r: string) => (r === 'self' ? store.ensureSelf() : ids.get(r)!);
    let count = 0;
    for (const f of facts) {
      const subjectId = idOf(f.subject);
      const objectEntityId = f.object === undefined ? null : idOf(f.object);
      if (objectEntityId === subjectId) {
        dropped++; // two refs resolved to one entity
        continue;
      }
      store.addFact({
        subjectId,
        predicate: f.predicate,
        objectEntityId,
        objectValue: f.value ?? null,
        statement: f.statement,
        level: f.level,
        exclusive: f.exclusive,
        validFrom: f.from,
        validTo: f.to,
        confidence: f.confidence,
        importance: f.importance,
        ...flags,
        extractor,
        episodeId: id,
      });
      count++;
    }
    // Conversation titles are provisional (the start of the user's words, Task 11); others were chosen.
    if (ep.source === 'conversation' && title) {
      db.raw.prepare('UPDATE episodes SET title = ? WHERE id = ?').run(title, id);
      store.indexDoc('episode', id, `${title}\n${ep.content}`, ep.ts, flags);
    }
    store.setExtraction(id, 'done');
    if (suspicious > 0) {
      appendAudit(db, { actor: 'legba', action: 'memory.extract.suspicious', payload: { episodeId: id, dropped: suspicious } });
    }
    return { entities: new Set(ids.values()).size, facts: count };
  });

  try {
    const r = written();
    return r ? { state: 'done', ...r, dropped } : none('retry');
  } catch (e) {
    log.warn('memory extraction not written:', e instanceof Error ? e.name : 'error');
    return retryLater();
  }
}
