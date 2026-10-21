import { statSync } from 'node:fs';
import { statfs } from 'node:fs/promises';
import { dirname } from 'node:path';
import type { MemoryChanged, MemoryItemKind, MemoryPressure } from '@ifa/protocol';
import { sizePageCache, type Db } from '../db/open.js';
import { loadLocalOnlySources } from '../legba/untrusted.js';
import { log } from '../log.js';
import { getSetting, setSetting } from '../settings/store.js';
import type { SettingsReader } from '../tools/types.js';
import { pruneActivity } from './activity.js';
import { captureTurn, type CapturedTurn, type MemoryHooks } from './capture.js';
import type { Embedder } from './embedding/embedder.js';
import { detectMergeCandidates } from './entities.js';
import { extractEpisode } from './extract.js';
import { compactDecayed, nextPurgeAt, purgeDue, type ForgetCtx } from './forget.js';
import { indexPending } from './indexer.js';
import type { MemoryModelEnv } from './models.js';
import { readMemorySettings, type MemorySettings } from './settings.js';
import type { MemoryStore } from './store.js';
import {
  CONDENSE_FLOOR_CHARS,
  CONDENSE_KEEP_IMPORTANCE,
  condense,
  dayKey,
  generateDaily,
  generateWeekly,
  missingPeriods,
  nextSummaryAt,
  type SummaryDeps,
} from './summaries.js';
import type { VectorIndex } from './vectors.js';

export interface WorkerDeps {
  db: Db;
  store: MemoryStore;
  index: VectorIndex;
  embedder: Embedder | null;
  env: MemoryModelEnv;
  settings: SettingsReader;
  power: () => Promise<{ onBattery: boolean; profile: 'auto' | 'reactive' | 'ultralight' }>;
  now: () => number;
  timeZone: string;
  emitChanged: (c: MemoryChanged) => void;
  /** Items were deleted (purge, compaction): called at once, before the debounced `emitChanged`. */
  forgotten?: () => void;
  /** Tells the owner storage is short (voice + panel, wired by the memory service). */
  notifyPressure: (p: MemoryPressure) => void;
  /** Free bytes on the database's volume (tests); default `statfs`. */
  freeDisk?: () => Promise<number>;
  /** Database file size and bytes in use (tests: a database over its budget); default from the file and its pages. */
  dbUse?: () => { fileBytes: number; usedBytes: number };
}

type TimerName = 'summary' | 'purge' | 'kick' | 'resume' | 'battery';
type KickReason = 'episode' | 'local_ready' | 'settings' | 'start' | 'forget';

const KICK_DEBOUNCE_MS = 20_000;
const RESUME_MS = 5_000;
const START_DELAY_MS = 60_000;
const BATTERY_RECHECK_MS = 15 * 60_000;
const EMIT_MIN_MS = 1_000;
const MAX_IDS = 500;
const EXTRACT_PER_PASS = 5;
const INDEX_BATCH = 32;
const INDEX_PER_PASS = 200;
const HISTORY_DAYS = 90;
/** A summary period or an episode to condense that keeps failing is left alone after this many tries (a day, for periods). */
const MAX_RETRIES = 3;
const CONDENSE_PER_PASS = 5;
/** The extreme case, the only one where episodes are condensed: under this much free disk... */
const EXTREME_FREE_BYTES = 1024 ** 3;
/** ...this long after the owner was first told. */
const EXTREME_AFTER_MS = 3_600_000;
/** A condensing round halves each candidate at most once; the next round waits this long. */
const ROUND_EVERY_MS = 24 * 3_600_000;
/** A round starts only if halving every candidate could cover this share of the shortfall. */
const MIN_COVER = 0.25;
/** Room a conversion VACUUM needs: its temporary copy plus the rollback journal, about twice the file. */
const VACUUM_ROOM = 2;
/** A conversion VACUUM that failed is not tried again for this long. */
const VACUUM_RETRY_MS = 24 * 3_600_000;
const PRESSURE_KEY = 'memory.pressure_state';
const VACUUM_FAILED_KEY = 'memory.vacuum_failed_at';

/** What survives a restart: when the owner was first and last told, the last round, and whether condensing stalled. */
interface PressureState {
  since: number;
  notifiedDay: string;
  condensing: boolean;
  /** Condensing cannot relieve this pressure: over until pressure ends. */
  stalled: boolean;
  lastRound: number | null;
}

const yieldTick = () => new Promise<void>((r) => setImmediate(r));
const errName = (e: unknown) => (e instanceof Error ? e.name : 'error');

/**
 * Zangbeto: memory's background work, one pass at a time, never during a turn. A pass purges forgets whose grace
 * has ended, extracts episodes, embeds documents, writes missing summaries, keeps the daily storage history and,
 * only when storage is short, tells the owner and in the extreme case condenses old episodes.
 */
export class MemoryWorker implements MemoryHooks {
  private readonly timers = new Map<TimerName, NodeJS.Timeout>();
  private controller: AbortController | null = null;
  private running: Promise<void> | null = null;
  private busy = false;
  private wanted = false;
  private stopped = false;
  private lastDaily: string | null = null;
  private retriesDay: string | null = null;
  private changes = { kinds: new Set<MemoryItemKind>(), upserted: new Set<string>(), full: false };
  private lastEmit = -Infinity;
  private emitTimer: NodeJS.Timeout | null = null;
  /** Periods (`day:…`, `week:…`) that keep failing or have nothing to say, and episodes that keep refusing to condense. */
  private readonly retries = new Map<string, number>();
  private readonly condenseTries = new Map<string, number>();
  /** Loaded from PRESSURE_KEY on the first pass; the round in progress is not persisted (a restart ends it). */
  private pressure: (PressureState & { round: { startBytes: number; done: Set<string>; condensed: number } | null }) | null | undefined;

  constructor(private readonly deps: WorkerDeps) {}

  start(): void {
    this.stopped = false;
    this.arm('kick', START_DELAY_MS, () => this.requestPass());
    this.armScheduled();
  }

  kick(reason: KickReason): void {
    if (this.stopped) return;
    if (reason === 'local_ready' || reason === 'settings') this.wakeWaiting();
    // New content may give a period that had nothing to say something to say.
    if (reason === 'episode' || reason === 'settings') for (const [k, n] of this.retries) if (n === Infinity) this.retries.delete(k);
    this.arm('kick', KICK_DEBOUNCE_MS, () => this.requestPass());
  }

  turnStarted(_turnId: string): void {
    this.busy = true;
    this.clear('resume');
    this.controller?.abort();
  }

  turnEnded(t: CapturedTurn | null): void {
    // Off the response path: the reply is never held up by memory.
    if (t)
      setImmediate(() => {
        // Stopped meanwhile: the database may already be closed.
        if (this.stopped) return;
        try {
          const { db } = this.deps;
          // No space can be freed: new raw episodes wait until the owner frees some (facts and summaries go on).
          if (this.rawPaused()) return;
          if (captureTurn(this.deps.store, t, { settings: this.deps.settings, localOnlySources: loadLocalOnlySources(db) })) this.kick('episode');
        } catch (e) {
          log.warn('memory capture failed:', errName(e));
        }
      });
    this.arm('resume', RESUME_MS, () => {
      this.busy = false;
      if (this.wanted) this.requestPass();
    });
  }

  /** Condensing stalled under pressure: raw conversation episodes are not written. */
  rawPaused(): boolean {
    this.ensurePressure();
    return this.pressure?.stalled === true;
  }

  async stop(): Promise<void> {
    this.stopped = true;
    for (const name of [...this.timers.keys()]) this.clear(name);
    if (this.emitTimer) clearTimeout(this.emitTimer);
    this.emitTimer = null;
    this.controller?.abort();
    await this.running;
  }

  armedTimers(): TimerName[] {
    return [...this.timers.keys()];
  }

  private arm(name: TimerName, ms: number, fire: () => void): void {
    this.clear(name);
    const t = setTimeout(() => {
      this.timers.delete(name);
      fire();
    }, Math.max(0, Math.min(ms, 2 ** 31 - 1)));
    t.unref();
    this.timers.set(name, t);
  }

  private clear(name: TimerName): void {
    const t = this.timers.get(name);
    if (t) clearTimeout(t);
    this.timers.delete(name);
  }

  /** Summary time, end of the next grace period, next extraction retry. */
  private armScheduled(): void {
    if (this.stopped) return;
    const { db, now, timeZone } = this.deps;
    const at = now();
    try {
      this.arm('summary', nextSummaryAt(at, readMemorySettings(this.deps.settings), timeZone) - at, () => this.requestPass());
      const purge = nextPurgeAt(db);
      if (purge === null) this.clear('purge');
      else this.arm('purge', purge - at, () => this.requestPass());
      const retry = db.raw
        .prepare("SELECT min(next_attempt_at) AS t FROM episodes WHERE extraction = 'pending' AND forget_at IS NULL AND next_attempt_at > ?")
        .get(at) as { t: number | null };
      if (retry.t !== null && !this.timers.has('kick')) this.arm('kick', retry.t - at, () => this.requestPass());
    } catch (e) {
      log.warn('memory timers:', errName(e));
    }
  }

  /** Episodes waiting for a local model are tried again. */
  private wakeWaiting(): void {
    try {
      this.deps.db.raw.prepare("UPDATE episodes SET extraction = 'pending' WHERE extraction = 'waiting_local'").run();
    } catch (e) {
      log.warn('memory wake:', errName(e));
    }
  }

  private requestPass(): void {
    if (this.stopped) return;
    if (this.busy || this.running) {
      this.wanted = true;
      return;
    }
    this.wanted = false;
    const controller = new AbortController();
    this.controller = controller;
    this.running = this.pass(controller.signal)
      .catch((e) => {
        log.warn('memory pass failed:', errName(e));
        return false;
      })
      .then((more) => {
        this.running = null;
        this.controller = null;
        // Interrupted by a turn: resumed after it.
        if (controller.signal.aborted) this.wanted = true;
        this.flush();
        this.armScheduled();
        if (!this.stopped && (more || this.wanted)) setImmediate(() => this.requestPass());
      });
  }

  /** One pass; `true` when work remains. */
  private async pass(signal: AbortSignal): Promise<boolean> {
    const { db, store, index, now, timeZone } = this.deps;
    const settings = readMemorySettings(this.deps.settings);
    const ctx: ForgetCtx = { db, index, now };
    let more = false;

    this.step('purge', () => {
      const r = purgeDue(ctx);
      if (r.episodes + r.facts + r.entities + r.summaries > 0) this.forgotten();
    });

    let p: Awaited<ReturnType<WorkerDeps['power']>> = { onBattery: false, profile: 'auto' };
    try {
      p = await this.deps.power();
    } catch (e) {
      log.warn('memory power:', errName(e));
    }
    const deferLocal = p.profile === 'ultralight' || (p.onBattery && p.profile === 'auto');
    let deferred = false;
    const env: MemoryModelEnv = deferLocal
      ? {
          ...this.deps.env,
          offline: () => {
            deferred = true;
            return null;
          },
        }
      : this.deps.env;
    const sdeps: SummaryDeps = { db, store, env, signal, now, timeZone };

    // Extraction.
    const due = db.raw
      .prepare(
        `SELECT id, extraction_attempts AS attempts FROM episodes WHERE extraction = 'pending' AND forget_at IS NULL
           AND (next_attempt_at IS NULL OR next_attempt_at <= ?) ORDER BY ts LIMIT ?`,
      )
      .all(now(), EXTRACT_PER_PASS + 1) as { id: string; attempts: number }[];
    if (due.length > EXTRACT_PER_PASS) more = true;
    for (const ep of due.slice(0, EXTRACT_PER_PASS)) {
      if (signal.aborted) return true;
      await yieldTick();
      try {
        const r = await extractEpisode(ep.id, { db, store, env, signal, now, timeZone });
        if (r.state === 'done') this.noteEpisode(ep.id);
      } catch (e) {
        log.warn('memory extraction failed:', errName(e));
        // Thrown, not answered: counted as an attempt so a broken episode cannot hold the queue.
        this.step('extraction state', () =>
          store.setExtraction(ep.id, ep.attempts + 1 >= MAX_RETRIES ? 'failed' : 'pending', ep.attempts + 1 >= MAX_RETRIES ? {} : { retryAt: now() + 10 * 60_000 }),
        );
      }
    }

    // Indexing, then merge suggestions for the entities embedded.
    const { embedder } = this.deps;
    const pendingDocs = db.raw.prepare("SELECT 1 FROM memory_docs WHERE embed_state = 'pending' LIMIT 1").get() !== undefined;
    if (embedder && pendingDocs && !signal.aborted) {
      if (deferLocal) deferred = true;
      else {
        const entities = (
          db.raw.prepare("SELECT ref_id AS id FROM memory_docs WHERE kind = 'entity' AND embed_state = 'pending'").all() as { id: string }[]
        ).map((r) => r.id);
        try {
          const r = await indexPending({ db, store, index, embedder }, { batch: INDEX_BATCH, signal, limit: INDEX_PER_PASS });
          // Only while it moves: a model change mid-pass leaves everything pending.
          if (r.remaining > 0 && r.embedded > 0 && !signal.aborted) more = true;
          // More vectors: a bigger page cache keeps recall fast.
          if (r.embedded > 0) sizePageCache(db.raw);
        } catch (e) {
          log.warn('memory indexing failed:', errName(e));
        }
        const embeddedNow = db.raw.prepare(
          "SELECT 1 FROM memory_docs d JOIN memory_vec v ON v.doc_id = d.id WHERE d.kind = 'entity' AND d.ref_id = ? AND d.embed_state = 'done'",
        );
        for (const id of entities) {
          if (signal.aborted) return true;
          this.step('merge candidates', () => {
            if (embeddedNow.get(id)) detectMergeCandidates(db, id);
          });
        }
      }
    }

    // Missing summaries; a period that keeps failing, or has nothing to say, is not asked again every pass.
    // A failing one gets its tries again each local day.
    const today = dayKey(now(), timeZone);
    if (this.retriesDay !== today) {
      this.retriesDay = today;
      for (const [k, n] of this.retries) if (n !== Infinity) this.retries.delete(k);
    }
    let periods = { days: [] as string[], weeks: [] as string[] };
    this.step('summaries', () => (periods = missingPeriods(db, now(), timeZone)));
    const todo = [
      ...periods.days.map((key) => ({ key: `day:${key}`, run: () => generateDaily(key, sdeps), period: 'day', start: key })),
      ...periods.weeks.map((key) => ({ key: `week:${key}`, run: () => generateWeekly(key, sdeps), period: 'week', start: key })),
    ].filter((t) => (this.retries.get(t.key) ?? 0) < MAX_RETRIES);
    for (const t of todo) {
      if (signal.aborted) return true;
      await yieldTick();
      try {
        const out = await t.run();
        if (out === 'created') {
          this.retries.delete(t.key);
          const row = db.raw.prepare('SELECT id FROM summaries WHERE period = ? AND period_start = ?').get(t.period, t.start) as { id: string } | undefined;
          if (row) this.note('summary', `summary:${row.id}`);
        } else if (out === 'empty') this.retries.set(t.key, Infinity);
        else if (out === 'retry' && !signal.aborted) this.retries.set(t.key, (this.retries.get(t.key) ?? 0) + 1);
      } catch (e) {
        log.warn('memory summary failed:', errName(e));
        this.retries.set(t.key, (this.retries.get(t.key) ?? 0) + 1);
      }
    }

    // Once per local day: storage history, activity pruning, compaction (only if enabled).
    if (this.lastDaily !== today && !signal.aborted) {
      this.lastDaily = today;
      this.step('storage history', () => this.snapshot(today));
      this.step('activity pruning', () => pruneActivity(db, now(), settings.activityRetentionDays));
      this.step('compaction', () => {
        if (compactDecayed(ctx, settings) > 0) this.forgotten();
      });
    }

    if (!signal.aborted) {
      try {
        if (await this.relievePressure(settings, sdeps)) more = true;
      } catch (e) {
        log.warn('memory pressure check failed:', errName(e));
      }
    }

    if (deferred && !this.timers.has('battery'))
      this.arm('battery', BATTERY_RECHECK_MS, () => {
        this.wakeWaiting();
        this.requestPass();
      });
    return more && !signal.aborted;
  }

  /** Runs a synchronous step; its failure never stops the pass. */
  private step(name: string, fn: () => void): void {
    try {
      fn();
    } catch (e) {
      log.warn(`memory ${name} failed:`, errName(e));
    }
  }

  /** Database file size for the day, last HISTORY_DAYS days kept. */
  private snapshot(day: string): void {
    const { db } = this.deps;
    const raw = getSetting(db, 'memory.storage_history');
    const history = (Array.isArray(raw) ? raw : []).filter(
      (h): h is { day: string; bytes: number } => typeof h?.day === 'string' && Number.isInteger(h?.bytes) && h.day !== day,
    );
    history.push({ day, bytes: statSync(db.path).size });
    history.sort((a, b) => a.day.localeCompare(b.day));
    setSetting(db, 'memory.storage_history', history.slice(-HISTORY_DAYS));
  }

  private dbUse(): { fileBytes: number; usedBytes: number } {
    if (this.deps.dbUse) return this.deps.dbUse();
    const { raw, path } = this.deps.db;
    const page = Number(raw.pragma('page_size', { simple: true }));
    const pages = Number(raw.pragma('page_count', { simple: true }));
    const free = Number(raw.pragma('freelist_count', { simple: true }));
    return { fileBytes: statSync(path).size, usedBytes: (pages - free) * page };
  }

  /**
   * Gives freed pages back to the disk and returns the real file size. A file not yet in incremental auto-vacuum
   * is converted once by a full VACUUM, only when the disk can hold its copy and journal; a failed conversion
   * waits a day. (Rollback journal, not WAL: the file shrinks at once.)
   */
  private reclaim(freeDisk: number): number {
    const { db, now } = this.deps;
    const { raw, path } = db;
    if (Number(raw.pragma('auto_vacuum', { simple: true })) === 2) raw.pragma('incremental_vacuum');
    else {
      const failedAt = getSetting(db, VACUUM_FAILED_KEY);
      if (freeDisk > VACUUM_ROOM * statSync(path).size && !(typeof failedAt === 'number' && now() - failedAt < VACUUM_RETRY_MS)) {
        try {
          raw.pragma('auto_vacuum = INCREMENTAL');
          raw.exec('VACUUM');
        } catch (e) {
          log.warn('memory vacuum failed:', errName(e));
          setSetting(db, VACUUM_FAILED_KEY, now());
        }
      }
    }
    return statSync(path).size;
  }

  private ensurePressure(): void {
    if (this.pressure !== undefined) return;
    const saved = this.loadPressure();
    this.pressure = saved && { ...saved, round: null };
  }

  private loadPressure(): PressureState | null {
    const v = getSetting(this.deps.db, PRESSURE_KEY) as Partial<PressureState> | null;
    if (!v || typeof v.since !== 'number' || typeof v.notifiedDay !== 'string') return null;
    return {
      since: v.since,
      notifiedDay: v.notifiedDay,
      condensing: v.condensing === true,
      stalled: v.stalled === true,
      lastRound: typeof v.lastRound === 'number' ? v.lastRound : null,
    };
  }

  private savePressure(): void {
    const p = this.pressure;
    setSetting(
      this.deps.db,
      PRESSURE_KEY,
      p ? { since: p.since, notifiedDay: p.notifiedDay, condensing: p.condensing, stalled: p.stalled, lastRound: p.lastRound } : null,
    );
  }

  /** Bytes halving every candidate could free, each kept at the floor at least. */
  private condensable(skip: string[]): number {
    const row = this.deps.db.raw
      .prepare(
        `SELECT coalesce(sum(max(0, b - max(?, b / 2))), 0) AS n FROM (
           SELECT length(CAST(content AS BLOB)) AS b FROM episodes
           WHERE pinned = 0 AND forget_at IS NULL AND extraction IN ('done', 'skipped') AND importance < ?
             AND length(content) > ? AND id NOT IN (SELECT value FROM json_each(?)))`,
      )
      .get(CONDENSE_FLOOR_CHARS, CONDENSE_KEEP_IMPORTANCE, CONDENSE_FLOOR_CHARS, JSON.stringify(skip)) as { n: number };
    return row.n;
  }

  /**
   * Storage pressure (owner decision): the owner is told first, again each day it lasts, and when it ends. Only
   * in the extreme case (under 1 GB free, an hour after the first notice) are old, unimportant episodes condensed:
   * one round a day at most, halving each candidate once toward the floor that keeps its substance, and only if
   * that could cover a quarter of the shortfall. After a round the freed space is reclaimed and the file measured.
   * When condensing cannot help (too little to gain, or a round freed nothing) it stalls until pressure ends, and
   * the owner is told. The state survives restarts. `true` when the current round has more episodes to go.
   */
  private async relievePressure(s: MemorySettings, sdeps: SummaryDeps): Promise<boolean> {
    const { db, now, timeZone } = this.deps;
    const freeDisk = await (this.deps.freeDisk ?? (async () => {
      const f = await statfs(dirname(db.path));
      return f.bavail * f.bsize;
    }))();
    const minFree = s.pressureMinFreeGb * 1024 ** 3;
    const maxDb = s.pressureMaxDbMb === null ? null : s.pressureMaxDbMb * 1024 ** 2;
    const use = this.dbUse();
    const overBudget = () => maxDb !== null && this.dbUse().usedBytes > maxDb;
    const disk = freeDisk < minFree;
    const database = overBudget();
    const report = (state: MemoryPressure['state']) =>
      this.deps.notifyPressure({
        state,
        reason: state === 'relieved' ? null : database ? 'database' : 'disk',
        freeDiskBytes: Math.max(0, Math.floor(freeDisk)),
        dbBytes: use.fileBytes,
        minFreeBytes: minFree,
        maxDbBytes: maxDb,
      });
    const today = dayKey(now(), timeZone);

    this.ensurePressure();
    if (!disk && !database) {
      if (this.pressure) {
        this.pressure = null;
        this.savePressure();
        this.condenseTries.clear();
        report('relieved');
      }
      return false;
    }
    if (!this.pressure) {
      this.pressure = { since: now(), notifiedDay: today, condensing: false, stalled: false, lastRound: null, round: null };
      this.savePressure();
      report('critical');
      return false;
    }
    const p = this.pressure;
    const stall = () => {
      p.stalled = true;
      this.savePressure();
      report('stalled');
    };
    if (p.notifiedDay !== today) {
      p.notifiedDay = today;
      this.savePressure();
      report(p.stalled ? 'stalled' : p.condensing ? 'condensing' : 'critical');
    }
    const extreme = freeDisk < EXTREME_FREE_BYTES && now() - p.since >= EXTREME_AFTER_MS;
    if (!s.pressureCondense || !extreme || p.stalled) return false;
    const maxed = [...this.condenseTries].filter(([, n]) => n >= MAX_RETRIES).map(([id]) => id);
    if (!p.round) {
      if (p.lastRound !== null && now() - p.lastRound < ROUND_EVERY_MS) return false;
      const shortfall = Math.max(disk ? minFree - freeDisk : 0, database ? use.usedBytes - maxDb! : 0);
      if (this.condensable(maxed) < MIN_COVER * shortfall) {
        stall();
        return false;
      }
      // A turn may have started during the free-disk read: the vacuum below is synchronous.
      if (sdeps.signal.aborted) return false;
      // Counted from its start, so a restart mid-round does not run another one within the day.
      p.lastRound = now();
      p.round = { startBytes: this.reclaim(freeDisk), done: new Set(), condensed: 0 };
      const first = !p.condensing;
      p.condensing = true;
      this.savePressure();
      if (first) report('condensing');
    }
    const round = p.round;

    const skip = [...maxed, ...round.done];
    const candidates = (
      db.raw
        .prepare(
          `SELECT id FROM episodes WHERE pinned = 0 AND forget_at IS NULL AND extraction IN ('done', 'skipped')
             AND length(content) > ? AND id NOT IN (SELECT value FROM json_each(?))
           ORDER BY importance, ts LIMIT ?`,
        )
        .all(CONDENSE_FLOOR_CHARS, JSON.stringify(skip), CONDENSE_PER_PASS + 1) as { id: string }[]
    ).map((r) => r.id);
    for (const id of candidates.slice(0, CONDENSE_PER_PASS)) {
      // Aborted: the round goes on at the next pass, this episode not counted.
      if (sdeps.signal.aborted) return false;
      if (database && !overBudget()) break;
      await yieldTick();
      const r = await condense(id, 0.5, sdeps);
      if (sdeps.signal.aborted) return false;
      round.done.add(id);
      if (r === 'condensed') {
        round.condensed++;
        this.note('episode', `episode:${id}`);
      } else if (r === 'skipped') this.condenseTries.set(id, MAX_RETRIES);
      else if (r === 'retry') this.condenseTries.set(id, (this.condenseTries.get(id) ?? 0) + 1);
    }
    if (candidates.length > CONDENSE_PER_PASS && !(database && !overBudget())) return true;

    // Round over: give the space back and measure it.
    p.round = null;
    if (round.condensed > 0 && this.reclaim(freeDisk) >= round.startBytes) stall();
    return false;
  }

  /** The episode and what its extraction wrote: graph node ids (fact ids for facts). */
  private noteEpisode(id: string): void {
    const { db } = this.deps;
    this.note('episode', `episode:${id}`);
    for (const r of db.raw.prepare('SELECT fact_id AS id FROM fact_sources WHERE episode_id = ?').all(id) as { id: string }[]) this.note('fact', r.id);
    for (const r of db.raw.prepare('SELECT entity_id AS id FROM episode_entities WHERE episode_id = ?').all(id) as { id: string }[])
      this.note('entity', `entity:${r.id}`);
  }

  private note(kind: MemoryItemKind, id: string): void {
    this.changes.kinds.add(kind);
    this.changes.upserted.add(id);
  }

  /** At most one notification per second; past MAX_IDS ids, `full`. */
  private flush(): void {
    const c = this.changes;
    if (!c.full && c.upserted.size === 0) return;
    if (this.emitTimer) return;
    const wait = this.lastEmit + EMIT_MIN_MS - this.deps.now();
    if (wait > 0) {
      this.emitTimer = setTimeout(() => {
        this.emitTimer = null;
        this.emitNow();
      }, wait);
      this.emitTimer.unref();
      return;
    }
    this.emitNow();
  }

  private forgotten(): void {
    this.changes.full = true;
    this.deps.forgotten?.();
  }

  private emitNow(): void {
    const c = this.changes;
    this.changes = { kinds: new Set(), upserted: new Set(), full: false };
    this.lastEmit = this.deps.now();
    const full = c.full || c.upserted.size > MAX_IDS;
    try {
      this.deps.emitChanged({
        kinds: full && c.kinds.size === 0 ? ['episode', 'fact', 'entity', 'summary'] : [...c.kinds],
        upserted: full ? [] : [...c.upserted],
        // Deletions come from purges and compaction, whose ids are not known here: they are sent as `full`.
        deleted: [],
        full,
      });
    } catch (e) {
      log.warn('memory changed notification failed:', errName(e));
    }
  }
}
