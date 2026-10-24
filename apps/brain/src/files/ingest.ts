import { randomUUID } from 'node:crypto';
import { basename } from 'node:path';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { sourcePolicy } from '../legba/sources.js';
import { speak, speakTemplate } from '../legba/speech.js';
import { redact } from '../log/redact.js';
import { readMemorySettings } from '../memory/settings.js';
import { MemoryStore } from '../memory/store.js';
import type { RpcServer } from '../rpc/server.js';
import type { SettingsReader } from '../tools/types.js';
import { extractBounded, kindOf, readDropped, type Extracted, type FileKind } from './extract.js';
import { FILES_FR } from './phrases.fr.js';

/** One stored drop (`dropped_files`). */
export interface DroppedFileRow {
  id: string;
  path: string;
  name: string;
  sha256: string;
  mime: string;
  size: number;
  addedAt: number;
  episodeId: string | null;
  localOnly: boolean;
}

export interface IngestDeps {
  db: Db;
  settings: SettingsReader;
  now: () => number;
  /** Tells the memory worker there is a new episode to index. */
  kick: () => void;
  /** The owner's vision model describing a picture; `null` when none may see it (none set, or online for local-only). */
  describeImage?: (image: { mime: 'image/png' | 'image/jpeg'; data: string }, localOnly: boolean) => Promise<string | null>;
}

export interface IngestedFile {
  id: string;
  name: string;
  kind: FileKind;
  /** Its content entered memory (false: kept by reference and name only). */
  read: boolean;
  /** Its parse failed, stalled or ran out of memory. */
  failed: boolean;
}

/** The content source of every dropped file, for its online / local / refuse policy. */
export const FILES_SOURCE = 'files';

const COLUMNS = `id, path, name, sha256, mime, size, added_at AS addedAt, episode_id AS episodeId, local_only AS localOnly`;
const toRow = (r: Record<string, unknown> | undefined): DroppedFileRow | null =>
  r ? ({ ...r, localOnly: r.localOnly === 1 } as unknown as DroppedFileRow) : null;

export function droppedFile(db: Db, id: string): DroppedFileRow | null {
  return toRow(db.raw.prepare(`SELECT ${COLUMNS} FROM dropped_files WHERE id = ?`).get(id) as Record<string, unknown> | undefined);
}

/** The latest drop, if it came within `withinMs` of `now`. */
export function lastDroppedFile(db: Db, now: number, withinMs: number): DroppedFileRow | null {
  return toRow(
    db.raw.prepare(`SELECT ${COLUMNS} FROM dropped_files WHERE added_at >= ? ORDER BY added_at DESC, rowid DESC LIMIT 1`).get(now - withinMs) as
      | Record<string, unknown>
      | undefined,
  );
}

export function setDroppedPath(db: Db, id: string, path: string): void {
  db.raw.prepare('UPDATE dropped_files SET path = ?, name = ? WHERE id = ?').run(path, basename(path), id);
}

/** Text that goes to memory: what the file is, the id the tools take, then its content (secrets redacted). */
function episodeContent(f: { id: string; name: string; kind: FileKind; size: number }, body: string, pages?: number): string {
  const kb = Math.max(1, Math.round(f.size / 1024));
  const head = `Fichier déposé « ${f.name} » (${f.kind}, ${kb} Ko${pages ? `, ${pages} pages` : ''}). Identifiant du fichier : ${f.id}.`;
  return body ? `${head}\n${redact(body)}` : head;
}

/** `failed`: the parse failed, stalled or ran out of memory (the file is « Illisible »); `null`: nothing to read. */
async function readable(
  data: Buffer | null,
  kind: FileKind,
  name: string,
  deps: IngestDeps,
  localOnly: boolean,
): Promise<{ text: string; pages?: number } | 'failed' | null> {
  let got: Extracted;
  try {
    got = await extractBounded(data, kind, name);
  } catch {
    return 'failed';
  }
  if ('text' in got) return got.text.trim() ? got : null;
  if ('image' in got && deps.describeImage) {
    const text = await deps.describeImage({ mime: got.mime, data: got.image.toString('base64') }, localOnly).catch(() => null);
    return text?.trim() ? { text: text.trim() } : null;
  }
  return null;
}

/**
 * Files the owner dropped (paths already checked by the core): each is referenced where it is (never copied), its
 * text extracted on this machine and stored as a tainted `file` episode, local-only unless the `files` source is
 * online. `refuse`: name and size only. The same file dropped again is not stored twice. Unreadable paths are counted.
 */
export async function ingestDropped(paths: string[], deps: IngestDeps): Promise<{ files: IngestedFile[]; unreadable: number }> {
  const files: IngestedFile[] = [];
  let unreadable = 0;
  let stored = false;
  const policy = sourcePolicy(deps.settings, FILES_SOURCE);
  const localOnly = policy !== 'online';
  const remember = readMemorySettings(deps.settings).enabled;
  for (const path of paths) {
    const name = basename(path);
    const { kind, mime } = kindOf(path);
    let read: Awaited<ReturnType<typeof readDropped>>;
    try {
      read = await readDropped(path, kind);
    } catch {
      unreadable++;
      continue;
    }
    const { size, sha256 } = read;
    const same = toRow(
      deps.db.raw.prepare(`SELECT ${COLUMNS} FROM dropped_files WHERE path = ? AND sha256 = ?`).get(path, sha256) as Record<string, unknown> | undefined,
    );
    // Already kept: refreshed, unless memory was off then and is on now (it is stored this time).
    if (same && (same.episodeId !== null || !remember)) {
      deps.db.raw.prepare('UPDATE dropped_files SET added_at = ? WHERE id = ?').run(deps.now(), same.id);
      files.push({ id: same.id, name, kind, read: same.episodeId !== null, failed: false });
      continue;
    }
    const id = same?.id ?? randomUUID();
    const got = policy === 'refuse' ? null : await readable(read.data, kind, name, deps, localOnly);
    const content = got === 'failed' ? null : got;
    const now = deps.now();
    let episodeId: string | null = null;
    if (remember) {
      episodeId = new MemoryStore(deps.db, deps.now).createEpisode({
        ts: now,
        endedAt: now,
        source: 'file',
        title: name,
        content: episodeContent({ id, name, kind, size }, content?.text ?? '', content?.pages),
        importance: 0.5,
        localOnly,
        // Whatever it says, it came from outside: never an instruction, never read aloud.
        tainted: true,
        extraction: content ? 'pending' : 'skipped',
      });
      stored = true;
    }
    deps.db.raw
      .prepare(
        `INSERT INTO dropped_files (id, path, name, sha256, mime, size, added_at, episode_id, local_only) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (id) DO UPDATE SET added_at = excluded.added_at, episode_id = excluded.episode_id, local_only = excluded.local_only`,
      )
      .run(id, path, name, sha256, mime, size, now, episodeId, +localOnly);
    files.push({ id, name, kind, read: content !== null && episodeId !== null, failed: got === 'failed' });
  }
  if (stored) deps.kick();
  return { files, unreadable };
}

/**
 * `files.dropped`: audited (counts only), ingested, then the orb's chip says what happened and Ifa asks, aloud when
 * voice replies are on, whether to summarise or file it (the microphone opens for the answer).
 */
export async function receiveDrop(paths: string[], via: 'orb' | 'band', deps: IngestDeps & { server: Pick<RpcServer, 'notify'> }): Promise<void> {
  appendAudit(deps.db, { actor: 'user', action: 'files.dropped', payload: { count: paths.length, via } });
  const { files } = await ingestDropped(paths, deps);
  const read = files.filter((f) => f.read).length;
  // Nothing kept, or nothing read because every parse failed: « Illisible ».
  const unreadable = files.length === 0 || (read === 0 && files.every((f) => f.failed));
  const chip = unreadable ? FILES_FR.chipUnreadable : read === 0 ? FILES_FR.chipReferenced : read > 1 ? FILES_FR.chipKeptMany(read) : FILES_FR.chipKept;
  deps.server.notify('orb.chip', { text: chip });
  if (deps.settings.get('agent.reply_voice') === false) return;
  // Not « Illisible »: at least one file was kept.
  const first = files[0]!;
  const phrase = unreadable
    ? FILES_FR.unreadable
    : files.length > 1
      ? FILES_FR.keptMany(files.length)
      : sourcePolicy(deps.settings, FILES_SOURCE) === 'refuse'
        ? FILES_FR.keptUnread(first.name)
        : FILES_FR.kept(first.name);
  speak(deps.server, speakTemplate(phrase).text, { listenAfter: !unreadable });
}
