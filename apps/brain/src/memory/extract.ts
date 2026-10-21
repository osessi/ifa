import type { EntityKind } from '@ifa/protocol';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { detectSuspicious } from '../legba/suspicious.js';
import type { TaintFlags } from '../legba/untrusted.js';
import { log } from '../log.js';
import { redact } from '../log/redact.js';
import type { CompleteResult, ModelProvider } from '../models/types.js';
import { recordUsage } from '../models/usage.js';
import { TOOL_NAMES } from '../tools/registry.js';
import { localDayStart } from './dates.js';
import { resolveEntity } from './entities.js';
import { chooseMemoryModel, type MemoryModel, type MemoryModelEnv } from './models.js';
import { cleanText, normName, normPredicate } from './normalize.js';
import { EXTRACTION_SCHEMA, EXTRACTION_SYSTEM_PROMPT, SAVE_MEMORY_TOOL, extractionMessage, withoutBlankOptionals, type ExtractionOutput } from './prompts.js';
import type { MemoryStore } from './store.js';

export { EXTRACTION_SCHEMA, withoutBlankOptionals, type ExtractionOutput };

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

/**
 * The only facts about the user that untrusted content may state, in either direction (`self` as subject or
 * object): who the user knows and is related to, as a link to an entity. Anything else about `self`
 * (preferences, habits, « always … », where to send things, even where they live or work) is a rule or a
 * claim about the owner that untrusted text must never write. When in doubt, drop. A kept relation loses
 * the model's free text: its statement is rebuilt from the names and the predicate (`templated`).
 */
const TAINTED_SELF_PREDICATES: ReadonlySet<string> = new Set([
  'knows',
  'friend_of',
  'colleague_of',
  'works_with',
  'met',
  'parent_of',
  'child_of',
  'sibling_of',
  'married_to',
  'partner_of',
]);

const none = (state: ExtractResult['state']): ExtractResult => ({ state, entities: 0, facts: 0, dropped: 0 });

type Fact = ExtractionOutput['facts'][number] & { from: number | null; to: number | null; templated: boolean };
interface Entity {
  name: string;
  kind: EntityKind;
  aliases: string[];
}

/** Text that looks like an injection, or that holds a secret `redact` recognises. */
const unsafe = (...texts: (string | undefined)[]) =>
  texts.some((t) => t !== undefined && (detectSuspicious(t, TOOL_NAMES).length > 0 || redact(t) !== t));

/** Items of a valid output that may be written for an episode with these flags. Pure. */
function screen(
  out: ExtractionOutput,
  flags: TaintFlags,
  ctx: { online: boolean; now: number; timeZone: string },
): { entities: Map<string, Entity>; facts: Fact[]; title: string; dropped: number; suspicious: number } {
  let dropped = 0;
  let suspicious = 0;

  const entities = new Map<string, Entity>();
  for (const e of out.entities) {
    const name = cleanText(e.name, 120);
    if (unsafe(e.name, ...(e.aliases ?? []))) suspicious++;
    else if (normName(name) && e.ref !== 'self' && !entities.has(e.ref)) {
      entities.set(e.ref, { name, kind: e.kind, aliases: (e.aliases ?? []).map((a) => cleanText(a, 120)).filter(Boolean) });
      continue;
    }
    dropped++;
  }

  const minT = localDayStart(...MIN_DATE, ctx.timeZone)!;
  const maxT = new Date(ctx.now).setUTCFullYear(new Date(ctx.now).getUTCFullYear() + 10);
  /** `null`: no date; `undefined`: invalid. */
  const day = (s: string | undefined): number | null | undefined => {
    if (s === undefined) return null;
    const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(s);
    const t = m ? localDayStart(+m[1]!, +m[2]!, +m[3]!, ctx.timeZone) : null;
    return t !== null && t >= minT && t <= maxT ? t : undefined;
  };
  const known = (r: string | undefined) => r === 'self' || (r !== undefined && entities.has(r));
  const cap = Math.min(flags.tainted ? CONFIDENCE_CAP.tainted : 1, ctx.online ? 1 : CONFIDENCE_CAP.local);

  const facts: Fact[] = [];
  for (const f of out.facts) {
    if (unsafe(f.predicate, f.value, f.statement)) {
      suspicious++;
      dropped++;
      continue;
    }
    const aboutSelf = f.subject === 'self' || f.object === 'self';
    const from = day(f.validFrom);
    const to = day(f.validTo);
    const ok =
      // Untrusted content never teaches Ifa how to behave, nor states anything about anyone: its only facts are
      // allowlisted relations between the owner and an entity (fail closed: a third party's « always … » is a rule too).
      !(flags.tainted && (f.level === 'procedural' || !(aboutSelf && f.object !== undefined && TAINTED_SELF_PREDICATES.has(normPredicate(f.predicate))))) &&
      known(f.subject) &&
      (f.object === undefined) !== (f.value === undefined) &&
      (f.object === undefined || known(f.object)) &&
      from !== undefined &&
      to !== undefined &&
      (from === null || to === null || from <= to) &&
      cleanText(f.statement, 300) !== '' &&
      (f.value === undefined || cleanText(f.value, 300) !== '');
    if (ok) facts.push({ ...f, from, to, confidence: Math.min(f.confidence, cap), templated: flags.tainted && aboutSelf });
    else dropped++;
  }

  let title = cleanText(out.title, 120);
  if (unsafe(out.title)) {
    title = '';
    suspicious++;
    dropped++;
  }
  return { entities, facts, title, dropped, suspicious };
}

/**
 * Episode → entities, mentions and dated facts, through one forced `save_memory` call. Local-only episodes
 * (or `mode = 'local'`) only reach an offline model, else they wait (`waiting_local`). The output must fit
 * `EXTRACTION_SCHEMA` whole; then each item is checked and dropped alone if it is invalid, suspicious or
 * holds a secret. Everything is written in one transaction with the episode's current flags.
 */
export async function extractEpisode(id: string, deps: ExtractDeps): Promise<ExtractResult> {
  const { db, store, env, signal, now, timeZone } = deps;
  const ep = store.getEpisode(id);
  if (!ep || ep.forgetAt !== null) throw new Error('extractEpisode: unknown or forgotten episode');

  const retryLater = (): ExtractResult => {
    const attempt = ep.extractionAttempts + 1;
    if (attempt >= MAX_ATTEMPTS) {
      store.setExtraction(id, 'failed');
      return none('failed');
    }
    store.setExtraction(id, 'pending', { retryAt: now() + BACKOFF_MIN[attempt - 1]! * 60_000 });
    return none('retry');
  };

  let model: MemoryModel | null;
  try {
    model = await chooseMemoryModel({ localOnly: ep.localOnly }, env);
  } catch (e) {
    // Routing refused (an online client offered for local-only content) or the router failed: wait, send nothing.
    log.warn('memory extraction routing refused:', e instanceof Error ? e.name : 'error');
    appendAudit(db, { actor: 'legba', action: 'memory.extract.routing_refused', payload: { episodeId: id } });
    model = null;
  }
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
  const parsed = call ? EXTRACTION_SCHEMA.safeParse(withoutBlankOptionals(call.args)) : null;
  if (!parsed?.success) return retryLater();
  const out = parsed.data;

  const extractor = `${client.online ? 'online' : 'local'}:${client.modelId}`;
  const write = db.raw.transaction(() => {
    const live = db.raw
      .prepare('SELECT forget_at AS forgetAt, local_only AS localOnly, tainted, importance, pinned, user_edited AS userEdited FROM episodes WHERE id = ?')
      .get(id) as { forgetAt: number | null; localOnly: number; tainted: number; importance: number; pinned: number; userEdited: number } | undefined;
    // Forgotten while the model was working: write nothing (an undo puts it back in the queue).
    if (!live || live.forgetAt !== null) return null;
    // Flags may have hardened during the call: screen with the current ones.
    const flags: TaintFlags = { localOnly: ep.localOnly || live.localOnly === 1, tainted: ep.tainted || live.tainted === 1 };
    const s = screen(out, flags, { online: client.online, now: now(), timeZone });

    const ids = new Map<string, string>();
    for (const [ref, e] of s.entities) ids.set(ref, resolveEntity(store, { ...e, ...flags, at: ep.ts }).id);
    store.addMentions(id, [...ids.values()], ep.ts);
    const idOf = (r: string) => (r === 'self' ? store.ensureSelf() : ids.get(r)!);
    const nameOf = (entityId: string) => store.getEntity(entityId)!.name;
    let facts = 0;
    let dropped = s.dropped;
    for (const f of s.facts) {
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
        statement: f.templated ? `${nameOf(subjectId)} ${normPredicate(f.predicate).replace(/_/g, ' ')} ${nameOf(objectEntityId!)}` : f.statement,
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
      facts++;
    }
    // Conversation titles are provisional (the start of the user's words, Task 11); others were chosen.
    if (ep.source === 'conversation' && s.title && live.userEdited === 0) {
      db.raw.prepare('UPDATE episodes SET title = ? WHERE id = ?').run(s.title, id);
      store.indexDoc('episode', id, `${s.title}\n${ep.content}`, ep.ts, flags);
    }
    // The model may only raise a clean episode's importance, and never over a value the user set (pinned,
    // edited, or changed since the episode was read).
    if (!flags.tainted && live.pinned === 0 && live.userEdited === 0 && live.importance === ep.importance && out.importance > live.importance) {
      db.raw.prepare('UPDATE episodes SET importance = ? WHERE id = ?').run(out.importance, id);
    }
    store.setExtraction(id, 'done');
    if (s.suspicious > 0) {
      appendAudit(db, { actor: 'legba', action: 'memory.extract.suspicious', payload: { episodeId: id, dropped: s.suspicious } });
    }
    return { entities: new Set(ids.values()).size, facts, dropped };
  });

  try {
    const r = write();
    return r ? { state: 'done', ...r } : none('retry');
  } catch (e) {
    log.warn('memory extraction not written:', e instanceof Error ? e.name : 'error');
    return retryLater();
  }
}
