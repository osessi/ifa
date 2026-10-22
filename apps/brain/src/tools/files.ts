import { isAbsolute } from 'node:path';
import { z } from 'zod';
import { filterDenied, policyFromSettings } from '../legba/policy.js';
import { ToolError, type ToolCtx, type ToolDeps, type ToolSpec } from './types.js';
import { currentOs, VOCAB_FR } from '../platform.js';
/** Words for this machine (tool descriptions stay fixed for the process). */
const V = VOCAB_FR[currentOs()];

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
      `l'élément est seulement montré dans ${V.theFileManager} (revealed).`,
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
    description: `Montre un fichier ou un dossier dans ${V.theFileManager}, sans l'ouvrir.`,
    risk: 'read',
    sideEffects: true,
    output: 'trusted',
    input: pathInput,
    targets: (i) => ({ paths: [i.path] }),
    summarize: (i) => `Montrer « ${baseName(i.path)} » dans ${V.theFileManager}`,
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
