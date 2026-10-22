import { statSync } from 'node:fs';
import { speak, speakTemplate } from '../legba/speech.js';
import {
  ErrorCode,
  type EntityRecord,
  type ForgetReport,
  type ForgetTarget,
  type MemoryChanged,
  type MemoryGraphParams,
  type MemoryItemKind,
  type MemoryListParams,
  type MemoryPressure,
  type MemorySearchParams,
  type MemoryStats,
  type MemoryUpdateParams,
  type MergeCandidate,
  memoryPressureSchema,
} from '@ifa/protocol';
import { memoryPressureSpokenFr } from '../agent/prompts.fr.js';
import type { Db } from '../db/open.js';
import { RpcError, type RpcServer } from '../rpc/server.js';
import { getSetting, setSetting } from '../settings/store.js';
import type { SettingsReader, ToolMemory } from '../tools/types.js';
import { screenTime } from './activity.js';
import { autoRecall, type AutoRecallBlock, type AutoRecallTarget } from './autoRecall.js';
import type { Embedder } from './embedding/embedder.js';
import { mergeEntities, pendingMerges, rejectMerge } from './entities.js';
import { exportMemory, type ExportCounts } from './export.js';
import { forgetNow } from './forget.js';
import { GraphSnapshots } from './graph.js';
import type { MemoryModelEnv } from './models.js';
import { applyLocalOnlyPolicy, recall } from './recall.js';
import { LIVE_SUMMARY, getRecord, listRecords, pinRecord, readRecord, updateRecord } from './records.js';
import { MemoryStore } from './store.js';
import { VectorIndex } from './vectors.js';
import { MemoryWorker, type WorkerDeps } from './worker.js';

/** The last pressure report (`null` once relieved), read back by `memory.stats`. */
const PRESSURE_LAST_KEY = 'memory.pressure_last';

export interface MemoryServiceOptions {
  db: Db;
  server: Pick<RpcServer, 'notify'>;
  /** The embedder of the moment (it can change or go away); `null`: words only. */
  embedderFor: () => Embedder | null;
  env: MemoryModelEnv;
  settings: SettingsReader;
  power: WorkerDeps['power'];
  now?: () => number;
  timeZone?: string;
}

/** Graph node id of an item; facts are edges, known by their own id. */
const nodeId = (kind: MemoryItemKind, id: string) => (kind === 'fact' ? id : `${kind}:${id}`);
const notFound = () => new RpcError(ErrorCode.InvalidParams, 'unknown memory item');

/**
 * The memory as the rest of the brain sees it: the agent's tools and automatic recall, the `memory.*` methods of
 * the memory window, and the background worker (Zangbeto). Every write tells the core (`memory.changed`); storage
 * pressure is told to the core and said aloud (`memory.pressure`, then the speech module).
 */
export class MemoryService implements ToolMemory {
  readonly db: Db;
  readonly index: VectorIndex;
  readonly worker: MemoryWorker;
  /** Frozen graph projections paged by the graph window; dropped on every forget, merge or full change. */
  readonly graphSnapshots: GraphSnapshots;
  private readonly now: () => number;
  private readonly timeZone: string;

  constructor(private readonly o: MemoryServiceOptions) {
    this.db = o.db;
    this.index = new VectorIndex(o.db);
    this.now = o.now ?? Date.now;
    this.timeZone = o.timeZone ?? Intl.DateTimeFormat().resolvedOptions().timeZone;
    this.graphSnapshots = new GraphSnapshots({ now: this.now });
    const store = new MemoryStore(o.db, this.now);
    this.worker = new MemoryWorker({
      db: o.db,
      store,
      index: this.index,
      // Read at each pass: the embedder can change with the settings or the hardware.
      get embedder() {
        return o.embedderFor();
      },
      env: o.env,
      settings: o.settings,
      power: o.power,
      now: this.now,
      timeZone: this.timeZone,
      emitChanged: (c) => this.changed(c),
      forgotten: () => this.graphSnapshots.invalidate(),
      notifyPressure: (p) => this.notifyPressure(p),
    });
  }

  start(): void {
    this.worker.start();
  }

  stop(): Promise<void> {
    return this.worker.stop();
  }

  embedder(): Embedder | null {
    return this.o.embedderFor();
  }

  /** `forget` / `restore` here come from the agent (« oublie ça », its undo); the window's forget goes through `forget()`. */
  kick(reason: Parameters<MemoryWorker['kick']>[0] | 'restore'): void {
    this.wake(reason === 'restore' ? 'episode' : reason);
    // What the agent's forget took (or its undo brought back) is not listed: the windows refresh in full.
    if (reason === 'forget' || reason === 'restore') this.changed({ kinds: ['episode', 'fact', 'entity', 'summary'], upserted: [], deleted: [], full: true });
  }

  private wake(reason: Parameters<MemoryWorker['kick']>[0]): void {
    // Every forget (the owner's or the agent's) drops the graph snapshots.
    if (reason === 'forget') this.graphSnapshots.invalidate();
    this.worker.kick(reason);
  }

  /** `privacy.local_only_sources` changed: stored items from newly local-only sources are flagged so. */
  policyChanged(): void {
    applyLocalOnlyPolicy(this.db);
    this.kick('settings');
    this.changed({ kinds: ['episode', 'fact', 'entity', 'summary'], upserted: [], deleted: [], full: true });
  }

  autoRecall(text: string, target: AutoRecallTarget): Promise<AutoRecallBlock | null> {
    return autoRecall(text, target, {
      db: this.db,
      index: this.index,
      embedder: this.embedder(),
      settings: this.o.settings,
      now: new Date(this.now()),
      timeZone: this.timeZone,
    });
  }

  /** The owner's search in the memory window: everything, local-only and untrusted included; no access counted. */
  async search(p: MemorySearchParams) {
    const res = await recall(
      {
        query: p.query,
        ...(p.from !== undefined ? { from: p.from } : {}),
        ...(p.to !== undefined ? { to: p.to } : {}),
        ...(p.when !== undefined ? { when: p.when } : {}),
        ...(p.kinds ? { kinds: p.kinds } : {}),
        ...(p.limit !== undefined ? { limit: p.limit } : {}),
      },
      { db: this.db, index: this.index, embedder: this.embedder(), now: new Date(this.now()), timeZone: this.timeZone },
    );
    return { hits: res.hits, range: res.range && { from: res.range.from, to: res.range.to }, mode: res.mode };
  }

  list(p: MemoryListParams) {
    return listRecords(this.db, p, this.now());
  }

  get(p: { kind: MemoryItemKind; id: string }) {
    const r = getRecord(this.db, p.kind, p.id, this.now());
    if (!r) throw notFound();
    return r;
  }

  update(p: MemoryUpdateParams): { ok: true } {
    updateRecord(this.db, p, this.now());
    // The changed text is embedded again.
    this.kick('episode');
    this.changed({ kinds: [p.kind], upserted: [nodeId(p.kind, p.id)], deleted: [], full: false });
    return { ok: true };
  }

  /** The owner's forget in the memory window: immediate, for good. */
  forget(targets: ForgetTarget[]): ForgetReport {
    const report = forgetNow({ db: this.db, index: this.index, now: this.now }, targets, 'user');
    this.wake('forget');
    const items = targets.filter((t): t is Extract<ForgetTarget, { id: string }> => t.kind !== 'activity');
    const kinds = [...new Set(items.map((t) => t.kind))];
    // What went with the targets (facts resting on them, summaries) is not listed: a full refresh.
    const cascaded = report.episodes + report.facts + report.entities + report.summaries > items.length;
    this.changed({ kinds, upserted: [], deleted: items.map((t) => nodeId(t.kind, t.id)), full: cascaded });
    return report;
  }

  pin(p: { kind: MemoryItemKind; id: string; pinned: boolean }): { ok: boolean } {
    const ok = pinRecord(this.db, p);
    if (ok) this.changed({ kinds: [p.kind], upserted: [nodeId(p.kind, p.id)], deleted: [], full: false });
    return { ok };
  }

  merges(): { candidates: MergeCandidate[] } {
    const now = this.now();
    const candidates: MergeCandidate[] = [];
    for (const m of pendingMerges(this.db)) {
      const a = readRecord(this.db, 'entity', m.a, now) as EntityRecord | null;
      const b = readRecord(this.db, 'entity', m.b, now) as EntityRecord | null;
      if (a && b) candidates.push({ id: m.id, a, b, score: m.score, reason: m.reason });
    }
    return { candidates };
  }

  /** The owner's decision on a suggested merge; `keep` defaults to `a`. */
  merge(p: { candidateId: number; decision: 'merge' | 'reject'; keep?: 'a' | 'b' }): { ok: boolean } {
    if (p.decision === 'reject') return { ok: rejectMerge(this.db, p.candidateId) };
    const c = this.db.raw
      .prepare("SELECT entity_a AS a, entity_b AS b FROM merge_candidates WHERE id = ? AND status = 'pending'")
      .get(p.candidateId) as { a: string; b: string } | undefined;
    if (!c) return { ok: false };
    const [keep, drop] = p.keep === 'b' ? [c.b, c.a] : [c.a, c.b];
    try {
      mergeEntities(this.db, keep, drop, 'user');
    } catch {
      // One side is gone (forgotten meanwhile).
      return { ok: false };
    }
    this.changed({ kinds: ['entity', 'fact'], upserted: [], deleted: [], full: true });
    return { ok: true };
  }

  export(p: { path: string; includeActivity: boolean; authorization?: 'biometric' }): { counts: ExportCounts } {
    return {
      counts: exportMemory(this.db, p.path, { includeActivity: p.includeActivity, authorization: p.authorization }, this.now()),
    };
  }

  /** Screen time of each range (the memory window's days). */
  screenTimeDays(ranges: { from: number; to: number }[]) {
    return { days: ranges.map((r) => ({ ...r, ...screenTime(this.db, r) })) };
  }

  graph(p: MemoryGraphParams) {
    return p.ids ? this.graphSnapshots.lookup(this.db, p.ids) : this.graphSnapshots.page(this.db, p);
  }

  stats(): MemoryStats {
    const n = (sql: string) => (this.db.raw.prepare(sql).get() as { n: number }).n;
    const embedder = this.embedder();
    const state = embedder?.state() ?? 'absent';
    const model = this.index.model();
    const history = getSetting(this.db, 'memory.storage_history');
    return {
      episodes: n('SELECT count(*) AS n FROM episodes WHERE forget_at IS NULL'),
      facts: n('SELECT count(*) AS n FROM facts WHERE forget_at IS NULL'),
      entities: n('SELECT count(*) AS n FROM entities WHERE forget_at IS NULL'),
      summaries: n(`SELECT count(*) AS n FROM summaries WHERE ${LIVE_SUMMARY}`),
      pendingExtraction: n("SELECT count(*) AS n FROM episodes WHERE extraction = 'pending' AND forget_at IS NULL"),
      waitingLocal: n("SELECT count(*) AS n FROM episodes WHERE extraction = 'waiting_local' AND forget_at IS NULL"),
      documents: n('SELECT count(*) AS n FROM memory_docs'),
      vectors: model ? this.index.count() : 0,
      embeddingModel: embedder?.modelId ?? null,
      embeddingState: state,
      mode: embedder && state !== 'absent' && model?.id === embedder.modelId ? 'hybrid' : 'fts_only',
      dbBytes: statSync(this.db.path).size,
      storageHistory: (Array.isArray(history) ? history : [])
        .filter((h): h is { day: string; bytes: number } => typeof h?.day === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(h.day) && Number.isInteger(h?.bytes) && h.bytes >= 0)
        .slice(-90),
      pressure: memoryPressureSchema.safeParse(getSetting(this.db, PRESSURE_LAST_KEY)).data ?? null,
    };
  }

  /** Storage is short: the core shows it (numbers only), and Ifa says it unless voice replies are off. */
  notifyPressure(p: MemoryPressure): void {
    setSetting(this.db, PRESSURE_LAST_KEY, p.state === 'relieved' ? null : p);
    this.o.server.notify('memory.pressure', p);
    if (this.o.settings.get('agent.reply_voice') !== false) speak(this.o.server, speakTemplate(memoryPressureSpokenFr(p)).text);
  }

  private changed(c: MemoryChanged): void {
    // Upserts leave snapshots alone (the window applies them as deltas); anything removed or reshaped drops them.
    if (c.full || c.deleted.length > 0) this.graphSnapshots.invalidate();
    // The protocol caps the id lists: past them, a full refresh.
    const full = c.full || c.upserted.length > 500 || c.deleted.length > 500;
    this.o.server.notify('memory.changed', full ? { ...c, upserted: c.upserted.slice(0, 500), deleted: c.deleted.slice(0, 500), full } : c);
  }
}
