import { closeSync, fsyncSync, openSync, renameSync, rmSync, writeSync } from 'node:fs';
import { isAbsolute } from 'node:path';
import { ErrorCode } from '@ifa/protocol';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { RpcError } from '../rpc/server.js';
import { LIVE_SUMMARY } from './records.js';

export interface ExportCounts {
  episodes: number;
  facts: number;
  entities: number;
  summaries: number;
  activity: number;
}

type Row = Record<string, unknown>;
const BATCH = 500;

const parseStats = (json: unknown): unknown => {
  try {
    return JSON.parse(String(json));
  } catch {
    return {};
  }
};

/**
 * The whole memory as one JSON file the owner asked for (plain text: the core asks a fresh biometric first and
 * picks the path with the save panel). Streamed row by row into a fresh `<path>.part` (exclusive create, `0o600`,
 * never through a planted link), then renamed; removed on any failure. Pending forgets are left out. Audited with
 * counts only, never the path.
 */
export function exportMemory(
  db: Db,
  path: string,
  opts: { includeActivity: boolean; authorization?: 'biometric' },
  now: number,
): ExportCounts {
  if (!isAbsolute(path) || !path.endsWith('.json') || path.includes('\0')) {
    throw new RpcError(ErrorCode.InvalidParams, 'export path must be absolute and end with .json');
  }
  const part = `${path}.part`;
  const counts: ExportCounts = { episodes: 0, facts: 0, entities: 0, summaries: 0, activity: 0 };
  // A file-system error message holds the path: only its code goes out (and to the log).
  const failed = (e: unknown) => {
    const code = (e as NodeJS.ErrnoException).code;
    return new RpcError(ErrorCode.Internal, `export failed${typeof code === 'string' ? `: ${code}` : ''}`);
  };
  let fd: number;
  try {
    // A stale `.part` (or a link planted there) goes; `wx` (O_EXCL) then never follows one put back meanwhile.
    rmSync(part, { force: true });
    fd = openSync(part, 'wx', 0o600);
  } catch (e) {
    throw failed(e);
  }
  let open = true;
  try {
    const out = (s: string) => writeSync(fd, s);
    out(`{"format":"ifa-memory","version":1,"exportedAt":${now}`);
    /** `select`: `<columns> FROM <table> WHERE <condition>`; rows go out in rowid order. */
    const section = (name: keyof ExportCounts, select: string, shape: (r: Row) => Row = (r) => r) => {
      out(`,${JSON.stringify(name)}:[`);
      let first = true;
      // In batches by rowid: better-sqlite3 runs no other statement while an iterator is open.
      const page = db.raw.prepare(`SELECT rowid AS _rowid, ${select} AND rowid > ? ORDER BY rowid LIMIT ${BATCH}`);
      let after = 0;
      for (;;) {
        const rows = page.all(after) as Row[];
        if (rows.length === 0) break;
        for (const { _rowid, ...r } of rows) {
          after = _rowid as number;
          out(`${first ? '' : ','}${JSON.stringify(shape(r))}`);
          first = false;
          counts[name]++;
        }
      }
      out(']');
    };
    const aliases = db.raw.prepare('SELECT alias FROM entity_aliases WHERE entity_id = ? ORDER BY alias');
    const sources = db.raw.prepare(
      'SELECT s.episode_id AS id FROM fact_sources s JOIN episodes e ON e.id = s.episode_id WHERE s.fact_id = ? AND e.forget_at IS NULL ORDER BY e.ts',
    );
    const flags = (r: Row, ...keys: string[]) => {
      for (const k of keys) r[k] = r[k] === 1;
      return r;
    };
    section(
      'entities',
      `id, kind, name, importance, pinned, user_edited AS userEdited, first_seen_at AS firstSeenAt, last_seen_at AS lastSeenAt,
         mention_count AS mentionCount, local_only AS localOnly, tainted FROM entities WHERE forget_at IS NULL`,
      (r) => ({ ...flags(r, 'pinned', 'userEdited', 'localOnly', 'tainted'), aliases: (aliases.all(r.id) as { alias: string }[]).map((a) => a.alias) }),
    );
    section(
      'facts',
      `id, subject_id AS subjectId, predicate, object_entity_id AS objectId, object_value AS value, statement, level, exclusive,
         valid_from AS validFrom, valid_to AS validTo, recorded_at AS recordedAt, status, superseded_by AS supersededBy, confidence,
         importance, pinned, user_edited AS userEdited, local_only AS localOnly, tainted FROM facts WHERE forget_at IS NULL`,
      (r) => ({
        ...flags(r, 'exclusive', 'pinned', 'userEdited', 'localOnly', 'tainted'),
        sourceEpisodeIds: (sources.all(r.id) as { id: string }[]).map((s) => s.id),
      }),
    );
    section(
      'episodes',
      `id, ts, ended_at AS endedAt, source, conversation_id AS conversationId, title, content, importance, pinned,
         local_only AS localOnly, tainted, compacted_at AS compactedAt FROM episodes WHERE forget_at IS NULL`,
      (r) => flags(r, 'pinned', 'localOnly', 'tainted'),
    );
    section(
      'summaries',
      `id, period, period_start AS periodStart, period_end AS periodEnd, content, stats_json AS stats, local_only AS localOnly,
         model, created_at AS createdAt FROM summaries WHERE ${LIVE_SUMMARY}${opts.includeActivity ? '' : " AND NOT (period = 'day' AND model IS NULL)"}`,
      (r) => {
        const stats = parseStats(r.stats) as Row;
        // Without activity: no per-app numbers, and no screen-time-only summary (filtered above).
        if (!opts.includeActivity && stats && typeof stats === 'object') delete stats.activity;
        return { ...flags(r, 'localOnly'), stats };
      },
    );
    if (opts.includeActivity) {
      section('activity', 'app, bundle_id AS bundleId, title, started_at AS start, ended_at AS end FROM activity WHERE 1');
    }
    out('}\n');
    fsyncSync(fd);
    closeSync(fd);
    open = false;
    renameSync(part, path);
  } catch (e) {
    if (open) closeSync(fd);
    rmSync(part, { force: true });
    throw failed(e);
  }
  appendAudit(db, {
    actor: 'user',
    action: 'memory.export',
    payload: {
      counts,
      includeActivity: opts.includeActivity,
      ...(opts.authorization ? { authorization: opts.authorization } : {}),
    },
  });
  return counts;
}
