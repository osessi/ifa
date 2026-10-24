import { readdir } from 'node:fs/promises';
import { basename, dirname, extname, isAbsolute, join, resolve, sep } from 'node:path';
import type { Db } from '../db/open.js';
import { isDeniedPath, realPath, type LegbaPolicy } from '../legba/policy.js';
import { normName } from '../memory/normalize.js';
import type { CoreClient } from '../tools/types.js';

/** Subfolders looked at under each owner-picked folder (the picked folder is depth 0). */
const MAX_DEPTH = 2;
const MAX_CANDIDATES = 200;
/** Names read in one candidate folder to compare with the dropped file. */
const MAX_ENTRIES = 500;
/** Candidates shown to the model, best first. */
export const SHOWN_CANDIDATES = 15;

export interface Candidate {
  folder: string;
  /** Files of the same type already in it. */
  sameType: number;
  /** Files whose name shares a word with the dropped file's name. */
  similarNames: number;
  /** Dropped files Ifa already filed there. */
  filedBefore: number;
  score: number;
}

export interface FilingDeps {
  db: Db;
  core: CoreClient;
  policy: LegbaPolicy;
}

/** Words of a file name worth comparing (« Devis_Awa-mars.pdf » → devis, awa, mars). */
const words = (name: string) =>
  new Set(
    normName(basename(name, extname(name)))
      .split(/[^\p{L}\p{N}]+/u)
      .filter((w) => w.length >= 3 && !/^\d+$/.test(w)),
  );

/** The folders the owner picked and macOS lets Ifa read (`folders.granted`), without Legba's denied paths. */
export async function grantedFolders(deps: Pick<FilingDeps, 'core' | 'policy'>): Promise<string[]> {
  const { folders } = await deps.core.request('folders.granted', {});
  return folders.filter((f) => !isDeniedPath(f, deps.policy));
}

/**
 * The folder's real path (links followed; a folder still to create through its nearest existing ancestor); `null`
 * for a relative path, any `..` segment or a path that cannot be resolved.
 */
export function canonicalFolder(path: string): string | null {
  if (!isAbsolute(path) || path.split(/[\\/]+/).includes('..')) return null;
  return realPath(resolve(path));
}

/** APFS and NTFS ignore case by default. */
const fold = (p: string) => (process.platform === 'darwin' || process.platform === 'win32' ? p.normalize('NFC').toLowerCase() : p.normalize('NFC'));

/** True if `folder`, canonical, is one of `roots` (canonical too) or under one. */
export function underRoots(folder: string, roots: string[]): boolean {
  const f = canonicalFolder(folder);
  if (f === null) return false;
  const target = fold(f);
  return roots.some((root) => {
    const r = canonicalFolder(root);
    if (r === null) return false;
    const dir = fold(r);
    return target === dir || target.startsWith(dir.endsWith(sep) ? dir : dir + sep);
  });
}

/**
 * Where a dropped file could go: every picked folder and its subfolders down to depth 2 (names only, hidden ones
 * skipped), scored by what already lives there (same type, shared name words) and where Ifa filed earlier drops of
 * the same type. Best first; the model picks among them.
 */
export async function filingCandidates(file: { name: string; path: string }, deps: FilingDeps): Promise<Candidate[]> {
  const roots = await grantedFolders(deps);
  const ext = extname(file.name).toLowerCase();
  const mine = words(file.name);
  const here = dirname(file.path);
  const filed = (deps.db.raw.prepare('SELECT path FROM dropped_files WHERE path != ?').all(file.path) as { path: string }[]).filter(
    (r) => extname(r.path).toLowerCase() === ext,
  );
  const out: Candidate[] = [];
  const visit = async (folder: string, depth: number): Promise<void> => {
    if (out.length >= MAX_CANDIDATES || isDeniedPath(folder, deps.policy)) return;
    let entries;
    try {
      entries = (await readdir(folder, { withFileTypes: true })).slice(0, MAX_ENTRIES);
    } catch {
      return;
    }
    let sameType = 0;
    let similarNames = 0;
    for (const e of entries) {
      if (!e.isFile() || e.name.startsWith('.')) continue;
      if (join(folder, e.name) === file.path) continue;
      if (ext && extname(e.name).toLowerCase() === ext) sameType++;
      if ([...words(e.name)].some((w) => mine.has(w))) similarNames++;
    }
    const filedBefore = filed.filter((r) => r.path.startsWith(folder + sep) && !r.path.slice(folder.length + 1).includes(sep)).length;
    // The folder it already lies in is no destination.
    if (folder !== here) out.push({ folder, sameType, similarNames, filedBefore, score: 3 * filedBefore + 2 * similarNames + sameType });
    if (depth >= MAX_DEPTH) return;
    for (const e of entries) {
      if (e.isDirectory() && !e.name.startsWith('.') && !e.name.endsWith('.app')) await visit(join(folder, e.name), depth + 1);
    }
  };
  for (const root of roots) await visit(root, 0);
  // Ties go to the deeper (more specific) folder.
  return out.sort((a, b) => b.score - a.score || b.folder.length - a.folder.length);
}

/** Why a folder is proposed, in a few French words. */
export function reasonOf(c: Candidate): string {
  if (c.filedBefore > 0) return `vous y avez déjà rangé ${c.filedBefore} fichier${c.filedBefore > 1 ? 's' : ''} de ce type`;
  if (c.similarNames > 0) return `${c.similarNames} fichier${c.similarNames > 1 ? 's' : ''} au nom proche s’y trouve${c.similarNames > 1 ? 'nt' : ''}`;
  if (c.sameType > 0) return `${c.sameType} fichier${c.sameType > 1 ? 's' : ''} du même type s’y trouve${c.sameType > 1 ? 'nt' : ''}`;
  return 'un de vos dossiers choisis';
}

/** The best destination for a dropped file and why; `null` when the owner picked no folder Ifa can read. */
export async function suggestDestination(file: { name: string; path: string }, deps: FilingDeps): Promise<{ folder: string; reason: string; candidates: Candidate[] } | null> {
  const candidates = await filingCandidates(file, deps);
  const best = candidates[0];
  return best ? { folder: best.folder, reason: reasonOf(best), candidates } : null;
}
