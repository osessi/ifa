import { existsSync, lstatSync } from 'node:fs';
import { basename, isAbsolute, join } from 'node:path';
import type { ModelProvider } from '../models/types.js';
import { z } from 'zod';
import { extractBounded, kindOf, readDropped } from '../files/extract.js';
import { canonicalFolder, grantedFolders, SHOWN_CANDIDATES, suggestDestination, underRoots } from '../files/filing.js';
import { droppedFile, FILES_SOURCE, lastDroppedFile, setDroppedPath, type DroppedFileRow } from '../files/ingest.js';
import { FILE_ERRORS_FR, FILE_SUMMARY_SYSTEM_FR, FILES_FR } from '../files/phrases.fr.js';
import { filterDenied, policyFromSettings } from '../legba/policy.js';
import { sourcePolicy } from '../legba/sources.js';
import { wrapUntrusted } from '../legba/untrusted.js';
import { log } from '../log.js';
import { recordUsage } from '../models/usage.js';
import { ToolError, type ToolCtx, type ToolDeps, type ToolMemory, type ToolSpec } from './types.js';

const absolutePath = z
  .string()
  .min(1)
  .max(1024)
  .refine((p) => isAbsolute(p), { message: 'chemin absolu attendu' })
  .describe('Chemin absolu, tel que rendu par files_search.');

const pathInput = z.object({ path: absolutePath });
type PathInput = z.infer<typeof pathInput>;

const baseName = (p: string) => p.replace(/\/+$/, '').split('/').pop() || p;

const searchInput = z.object({
  query: z.string().trim().min(1).max(200).describe('Mots du nom recherché.'),
  kind: z.enum(['any', 'folder', 'document', 'image', 'audio', 'video', 'app']).default('any'),
  limit: z.number().int().min(1).max(20).default(10),
});
type SearchInput = z.infer<typeof searchInput>;

export interface FoundFile {
  path: string;
  name: string;
  kind: string;
  /** Nom du dossier parent : distingue deux éléments de même nom. */
  parent: string;
  /** Date de modification, ISO 8601 ; `null` si le système en rend une invalide. */
  modifiedAt: string | null;
}

/** Millisecondes depuis l'époque → ISO 8601 ; date hors des bornes de `Date` → `null`. */
function isoDate(ms: number): string | null {
  const d = new Date(ms);
  return Number.isNaN(d.getTime()) ? null : d.toISOString();
}

export interface SearchResult {
  items: FoundFile[];
  /** Plusieurs candidats : les présenter avec ce qui les distingue et demander lequel. */
  ambiguous: boolean;
}

/** Résultats demandés au cœur en plus, pour compenser ceux que les chemins interdits retirent. */
const SEARCH_OVERFETCH = 2;

export function filesSearchTool(deps: ToolDeps): ToolSpec<SearchInput, SearchResult> {
  return {
    name: 'files_search',
    description:
      "Cherche des fichiers, dossiers ou applications de l'utilisateur par leur nom. Rend pour chacun le chemin, " +
      "le dossier parent et la date de modification ; si plusieurs correspondent (ambiguous), présente-les avec ce " +
      'qui les distingue et demande lequel.',
    risk: 'read',
    sideEffects: false,
    output: 'untrusted',
    source: 'files',
    input: searchInput,
    summarize: (i) => `Chercher « ${i.query} »`,
    async run(i: SearchInput) {
      const { items } = await deps.core.request('system.search', {
        query: i.query,
        kind: i.kind,
        limit: Math.min(50, i.limit * SEARCH_OVERFETCH),
      });
      const policy = policyFromSettings((key) => deps.settings.get(key), deps.home);
      const kept = filterDenied(items, policy)
        .slice(0, i.limit)
        .map((it) => ({
          path: it.path,
          name: it.name,
          kind: it.kind,
          parent: it.parent,
          modifiedAt: isoDate(it.modifiedAt),
        }));
      return { items: kept, ambiguous: kept.length > 1 };
    },
  };
}

export interface OpenResult {
  opened: boolean;
  /** Seulement montré dans le Finder (application par défaut non sûre, ou demande de le montrer). */
  revealed: boolean;
}

export function filesOpenTool(deps: ToolDeps): ToolSpec<PathInput, OpenResult> {
  return {
    name: 'files_open',
    description:
      "Ouvre un fichier ou un dossier avec son application par défaut. Si cette application n'est pas sûre, " +
      "l'élément est seulement montré dans le Finder (revealed).",
    risk: 'read',
    sideEffects: true,
    // Ouvrir avec une application peut lancer du code : au moins une action externe.
    opensFiles: true,
    output: 'trusted',
    input: pathInput,
    targets: (i) => ({ paths: [i.path] }),
    summarize: (i) => `Ouvrir « ${baseName(i.path)} »`,
    async run(i: PathInput) {
      // Le cœur vérifie le type, l'application validée et sa liste d'interdits (open_path).
      const { revealed } = await deps.core.request('system.open', { target: { kind: 'path', path: i.path } });
      return { opened: !revealed, revealed: revealed === true };
    },
  };
}

export function filesRevealTool(deps: ToolDeps): ToolSpec<PathInput, OpenResult> {
  return {
    name: 'files_reveal',
    description: "Montre un fichier ou un dossier dans le Finder, sans l'ouvrir.",
    risk: 'read',
    sideEffects: true,
    output: 'trusted',
    input: pathInput,
    targets: (i) => ({ paths: [i.path] }),
    summarize: (i) => `Montrer « ${baseName(i.path)} » dans le Finder`,
    async run(i: PathInput) {
      await deps.core.request('system.open', { target: { kind: 'reveal', path: i.path } });
      return { opened: false, revealed: true };
    },
  };
}

/** Jeton d'annulation du cœur : clé symbole, donc absent de toute sérialisation vers le modèle. */
export const UNDO_TOKEN: unique symbol = Symbol('undoToken');

export interface TrashResult {
  path: string;
  trashedPath: string;
  [UNDO_TOKEN]?: string;
}

export function filesTrashTool(deps: ToolDeps): ToolSpec<PathInput, TrashResult> {
  return {
    name: 'files_trash',
    description: "Met un fichier ou un dossier à la corbeille (annulable). Demande toujours l'accord de l'utilisateur.",
    risk: 'local_write',
    sideEffects: true,
    output: 'trusted',
    input: pathInput,
    targets: (i) => ({ paths: [i.path] }),
    approval: (i) => ({ tool: 'system.trash', params: { path: i.path } }),
    summarize: (i) => `Mettre « ${baseName(i.path)} » à la corbeille`,
    async run(i: PathInput, ctx: ToolCtx) {
      const res = await deps.core.request('system.trash', {
        path: i.path,
        ...(ctx.approval ? { approval: ctx.approval } : {}),
      });
      const out: TrashResult = { path: i.path, trashedPath: res.trashedPath };
      if (res.undoToken) out[UNDO_TOKEN] = res.undoToken;
      return out;
    },
    async undo(out: TrashResult) {
      const token = out[UNDO_TOKEN];
      if (!token) throw new ToolError('undo_unavailable', 'Annulation impossible.');
      // Jeton d'annulation lié par le cœur à ce déplacement exact (corbeille → emplacement d'origine).
      await deps.core.request('system.move', { from: out.trashedPath, to: out.path, approval: token });
    },
  };
}

const moveInput = z.object({
  from: absolutePath,
  to: absolutePath.describe('Chemin absolu de destination : dossier existant ou nouveau chemin.'),
});
type MoveInput = z.infer<typeof moveInput>;

export interface MoveResult {
  from: string;
  /** Emplacement final (dans le dossier de destination s'il existait). */
  movedPath: string;
  [UNDO_TOKEN]?: string;
}

export function filesMoveTool(deps: ToolDeps): ToolSpec<MoveInput, MoveResult> {
  return {
    name: 'files_move',
    description: "Déplace ou renomme un fichier ou un dossier (annulable). Demande toujours l'accord de l'utilisateur.",
    risk: 'local_write',
    sideEffects: true,
    output: 'trusted',
    input: moveInput,
    targets: (i) => ({ paths: [i.from, i.to] }),
    approval: (i) => ({ tool: 'system.move', params: { from: i.from, to: i.to } }),
    summarize: (i) => `Déplacer « ${baseName(i.from)} » vers ${i.to}`,
    async run(i: MoveInput, ctx: ToolCtx) {
      const res = await deps.core.request('system.move', {
        from: i.from,
        to: i.to,
        ...(ctx.approval ? { approval: ctx.approval } : {}),
      });
      const out: MoveResult = { from: i.from, movedPath: res.movedPath ?? i.to };
      if (res.undoToken) out[UNDO_TOKEN] = res.undoToken;
      return out;
    },
    async undo(out: MoveResult) {
      const token = out[UNDO_TOKEN];
      if (!token) throw new ToolError('undo_unavailable', 'Annulation impossible.');
      // Jeton lié par le cœur à ce déplacement inverse exact (élément déplacé → emplacement d'origine).
      await deps.core.request('system.move', { from: out.movedPath, to: out.from, approval: token });
    },
  };
}

// --- Files the owner dropped on the orb or the band (step 12) -----------------------------

/** « résume-le », « range ça » without a name: the latest drop, if this recent. */
const LAST_DROP_MS = 30 * 60_000;
/** Characters of a file given to the summary model. */
const SUMMARY_INPUT_CHARS = 24_000;
const SUMMARY_MAX_SENTENCES = 3;

/** At most `max` sentences (the summary is said aloud and shown in the bubble). */
export function firstSentences(text: string, max = SUMMARY_MAX_SENTENCES): string {
  const sentences = text.replace(/\s+/g, ' ').trim().match(/[^.!?…]+(?:[.!?…]+|$)/g) ?? [];
  return sentences.slice(0, max).join(' ').replace(/\s+/g, ' ').trim();
}

const isFile = (path: string) => {
  try {
    return lstatSync(path).isFile();
  } catch {
    return false;
  }
};

const fileIdInput = z.string().uuid().describe('Identifiant du fichier (rendu par file_get ou lu dans la mémoire).');

const getInput = z.object({
  fileId: fileIdInput.optional().describe('Identifiant du fichier ; absent : le dernier fichier donné à Ifa.'),
  want: z
    .enum(['info', 'summary', 'folder'])
    .default('info')
    .describe('info : nom et emplacement actuel ; summary : résumé en trois phrases ; folder : dossier proposé pour le ranger.'),
});
type GetInput = z.infer<typeof getInput>;

const LOCAL: unique symbol = Symbol('localOnly');
interface GetOutput {
  fileId: string;
  name: string;
  path: string;
  exists: boolean;
  summary?: string;
  proposed?: { folder: string; reason: string };
  otherFolders?: string[];
  [LOCAL]: boolean;
}

export function droppedFileTools(deps: ToolDeps, memory: ToolMemory): ToolSpec<any, any>[] {
  const policy = () => policyFromSettings((key) => deps.settings.get(key), deps.home);
  /** Owner-picked folders last read by `file_get` (folder): `file_file_away` checks its destination against them. */
  let roots: string[] | null = null;

  const rowOf = (fileId: string | undefined): DroppedFileRow => {
    const row = fileId ? droppedFile(memory.db, fileId) : lastDroppedFile(memory.db, deps.now().getTime(), LAST_DROP_MS);
    if (!row) throw new ToolError('not_found', FILE_ERRORS_FR.unknown);
    return row;
  };

  async function summarize(row: DroppedFileRow, localOnly: boolean, ctx: ToolCtx): Promise<string> {
    if (sourcePolicy(deps.settings, FILES_SOURCE) === 'refuse') throw new ToolError('refused', FILE_ERRORS_FR.refused);
    const { kind } = kindOf(row.path);
    let text: string;
    try {
      // Opened once, never through a link; parsed in a bounded worker.
      const got = await extractBounded((await readDropped(row.path, kind)).data, kind, row.name);
      if (!('text' in got) || !got.text.trim()) throw new Error('no text');
      text = got.text.slice(0, SUMMARY_INPUT_CHARS);
    } catch {
      throw new ToolError('unreadable', FILE_ERRORS_FR.unreadable);
    }
    const model = await deps.files?.pick({ localOnly: localOnly || ctx.taint.localOnly });
    if (!model) throw new ToolError('no_model', FILE_ERRORS_FR.noModel);
    const res = await model.client.complete({
      system: FILE_SUMMARY_SYSTEM_FR,
      messages: [{ role: 'user', content: wrapUntrusted({ source: FILES_SOURCE, content: text }).text }],
      tools: [],
      signal: ctx.signal,
      maxOutputTokens: 400,
    });
    try {
      recordUsage(memory.db, {
        ts: deps.now().getTime(),
        turnId: ctx.turnId,
        role: model.role,
        provider: (model.info?.provider ?? 'local') as ModelProvider,
        model: model.client.modelId,
        ...(model.info?.baseUrl ? { baseUrl: model.info.baseUrl } : {}),
        inputTokens: res.usage.inputTokens,
        outputTokens: res.usage.outputTokens,
      });
    } catch (e) {
      log.warn('file summary usage not recorded:', e instanceof Error ? e.name : 'error');
    }
    return firstSentences(res.text);
  }

  const get: ToolSpec<GetInput, GetOutput> = {
    name: 'file_get',
    description:
      'Un fichier que l’utilisateur a donné à Ifa (déposé sur l’orbe ou la bande) : son nom et son emplacement actuel, ' +
      'un résumé (want summary, à rendre tel quel, trois phrases au plus) ou le dossier où le ranger (want folder, parmi ' +
      'les dossiers choisis par l’utilisateur). Sans fileId : le dernier fichier donné. Pour « range ça », demande folder ' +
      'puis propose le dossier avec file_file_away.',
    risk: 'read',
    sideEffects: false,
    output: 'untrusted',
    source: FILES_SOURCE,
    // Replaces `output: 'untrusted'` for the turn's taint: always tainted, local-only as the file was stored.
    flags: (o) => ({ tainted: true, localOnly: o[LOCAL] }),
    input: getInput,
    timeoutMs: 60_000,
    summarize: (i) => (i.want === 'summary' ? 'Résumer le fichier' : i.want === 'folder' ? 'Chercher où ranger le fichier' : 'Retrouver le fichier'),
    async run(i, ctx) {
      const row = rowOf(i.fileId);
      const exists = isFile(row.path);
      // As stored at the drop, or stricter now: the owner may have made the « Fichiers » source local since.
      const localOnly = row.localOnly || sourcePolicy(deps.settings, FILES_SOURCE) !== 'online';
      const out: GetOutput = { fileId: row.id, name: row.name, path: row.path, exists, [LOCAL]: localOnly };
      if (i.want === 'info') return out;
      if (!exists) throw new ToolError('missing', FILE_ERRORS_FR.missing);
      if (i.want === 'summary') return { ...out, summary: await summarize(row, localOnly, ctx) };
      const p = policy();
      const found = await suggestDestination(row, { db: memory.db, core: deps.core, policy: p });
      roots = await grantedFolders({ core: deps.core, policy: p });
      if (!found) throw new ToolError('no_folders', FILE_ERRORS_FR.noFolders);
      return {
        ...out,
        proposed: { folder: found.folder, reason: found.reason },
        otherFolders: found.candidates.slice(1, SHOWN_CANDIDATES).map((c) => c.folder),
      };
    },
  };

  const FROM: unique symbol = Symbol('from');
  const awayInput = z.object({
    fileId: fileIdInput,
    folder: absolutePath.describe('Dossier de destination : celui proposé par file_get (folder), un autre de sa liste, ou celui que l’utilisateur a nommé.'),
  });
  type AwayInput = z.infer<typeof awayInput> & { [FROM]?: string };
  const UNDO: unique symbol = Symbol('undo');
  interface AwayOutput {
    fileId: string;
    movedPath: string;
    [FROM]: string;
    [UNDO]?: string;
  }

  const away: ToolSpec<AwayInput, AwayOutput> = {
    name: 'file_file_away',
    description:
      'Range un fichier donné à Ifa dans un des dossiers choisis par l’utilisateur (annulable). Demande toujours son accord, ' +
      'avec la destination affichée.',
    risk: 'local_write',
    sideEffects: true,
    output: 'trusted',
    input: awayInput,
    // Where the file is now and the destination's real path, fixed once: the card and the move name exactly them.
    resolve: (i) => ({ ...i, folder: canonicalFolder(i.folder) ?? '', [FROM]: droppedFile(memory.db, i.fileId)?.path ?? '' }),
    precheck: (i) => {
      if (!i[FROM]) return new ToolError('not_found', FILE_ERRORS_FR.unknown);
      if (!i.folder) return new ToolError('not_allowed', FILE_ERRORS_FR.notAllowed);
      if (!existsSync(i[FROM])) return new ToolError('missing', FILE_ERRORS_FR.missing);
      if (roots === null) return new ToolError('folder_first', 'Demande d’abord le dossier avec file_get (want folder).');
      if (!underRoots(i.folder, roots)) return new ToolError('not_allowed', FILE_ERRORS_FR.notAllowed);
      return null;
    },
    targets: (i) => ({ paths: [i[FROM] ?? '', i.folder] }),
    approval: (i) => ({ tool: 'system.move', params: { from: i[FROM] ?? '', to: i.folder } }),
    summarize: (i) => `Ranger « ${basename(i[FROM] ?? '')} » dans ${i.folder}`,
    logLabel: 'Ranger un fichier',
    async run(i, ctx) {
      const from = i[FROM] ?? '';
      // Checked again after the card: a folder the owner un-picked meanwhile is refused.
      if (!underRoots(i.folder, await grantedFolders({ core: deps.core, policy: policy() }))) throw new ToolError('not_allowed', FILE_ERRORS_FR.notAllowed);
      const res = await deps.core.request('system.move', { from, to: i.folder, ...(ctx.approval ? { approval: ctx.approval } : {}) });
      const movedPath = res.movedPath ?? join(i.folder, basename(from));
      setDroppedPath(memory.db, i.fileId, movedPath);
      deps.files?.chip(FILES_FR.chipFiled(basename(i.folder)));
      const out: AwayOutput = { fileId: i.fileId, movedPath, [FROM]: from };
      if (res.undoToken) out[UNDO] = res.undoToken;
      return out;
    },
    async undo(out) {
      const token = out[UNDO];
      if (!token) throw new ToolError('undo_unavailable', 'Annulation impossible.');
      await deps.core.request('system.move', { from: out.movedPath, to: out[FROM], approval: token });
      setDroppedPath(memory.db, out.fileId, out[FROM]);
    },
  };

  return [get, away];
}
