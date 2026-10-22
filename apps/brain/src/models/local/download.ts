import { createHash, randomUUID, type Hash } from 'node:crypto';
import { createReadStream, existsSync, readFileSync, statSync } from 'node:fs';
import { mkdir, open, readFile, rename, rm, statfs, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { z } from 'zod';
import type { HardwareInfo, LocalDownloadError, LocalDownloadParams, LocalDownloadProgress, LocalLibraryEntry } from '@ifa/protocol';
import { isAllowedHfHost } from '../../../../../scripts/hf-hosts.mjs';
import { log } from '../../log.js';
import { EMBEDDING_MODELS, EMBEDDING_SUBDIR, type EmbeddingModelEntry } from '../../memory/embedding/models.js';
import { LLM_SUBDIR, type LocalModelRef } from './llama.js';
import { ACTIVE_TIERS, LOCAL_MODELS, TIERS, libraryFor, selectTier, type ActiveTierId, type LocalModelEntry, type TierPrefs } from './tiers.js';

/**
 * Bibliothèque des modèles locaux : modèles recommandés du tableau des paliers et GGUF ajoutés
 * par l'utilisateur (dépôt + fichier, ou URL Hugging Face). Rien n'est téléchargé sans une
 * demande explicite. Téléchargements depuis `https://huggingface.co` seulement (et ses CDN
 * `*.hf.co` / `*.huggingface.co` après redirection), sans identifiants ; reprise, contrôle de
 * l'espace disque, de la taille et du SHA-256 ; écriture dans un fichier `.part` renommé à la
 * fin. Aucun fichier téléchargé n'est jamais exécuté.
 */

export class LocalStoreError extends Error {
  constructor(
    readonly code: LocalDownloadError,
    message: string,
  ) {
    super(message);
    this.name = 'LocalStoreError';
  }
}

export interface HfRef {
  repo: string;
  /** Chemin du fichier dans le dépôt (sous-dossiers permis). */
  file: string;
  revision: string;
}

const NAME_RE = /^[A-Za-z0-9][A-Za-z0-9._-]{0,95}$/;
const FILE_SEGMENT_RE = /^[A-Za-z0-9_][A-Za-z0-9._-]{0,199}$/;
const REVISION_RE = /^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$/;
const COMMIT_RE = /^[0-9a-f]{40}$/;
const HF_ORIGIN = 'https://huggingface.co';
const MAX_REDIRECTS = 5;
/** Marge laissée libre sur le disque en plus du fichier. */
export const DISK_MARGIN_BYTES = 512 * 1024 * 1024;
const PROGRESS_INTERVAL_MS = 250;
const MANIFEST = 'library.json';

const invalid = (message: string) => new LocalStoreError('invalid_ref', message);

function checkRepo(repo: string): string {
  const parts = repo.split('/');
  if (parts.length !== 2 || !parts.every((p) => NAME_RE.test(p) && !p.includes('..'))) throw invalid('dépôt invalide (propriétaire/nom)');
  return repo;
}

function checkFile(file: string): string {
  const parts = file.split('/');
  if (file.length > 300 || parts.length > 5 || !parts.every((p) => FILE_SEGMENT_RE.test(p) && !p.includes('..'))) {
    throw invalid('nom de fichier invalide');
  }
  if (!/\.gguf$/i.test(file)) throw invalid('seuls les fichiers .gguf sont acceptés');
  // Modèle découpé en plusieurs fichiers : un seul morceau ne se charge pas.
  if (/-\d{5}-of-\d{5}\.gguf$/i.test(file)) throw invalid('modèle en plusieurs morceaux : non pris en charge');
  return file;
}

function checkRevision(revision: string): string {
  if (!REVISION_RE.test(revision) || revision.includes('..')) throw invalid('révision invalide');
  return revision;
}

/** Allowed hosts (exact patterns, shared with `scripts/fetch-models.mjs --llm`). */
export { isAllowedHfHost };

/** Dépôt + fichier (+ révision), ou URL `https://huggingface.co/<dépôt>/(resolve|blob)/<révision>/<fichier>`. */
export function parseHfRef(input: { repo: string; file: string; revision?: string } | { url: string }): HfRef {
  if ('url' in input) {
    let url: URL;
    try {
      url = new URL(input.url);
    } catch {
      throw invalid('URL illisible');
    }
    if (url.protocol !== 'https:' || url.hostname !== 'huggingface.co' || url.username || url.password || url.port) {
      throw invalid('URL https://huggingface.co seulement');
    }
    if (url.pathname.includes('%')) throw invalid('URL encodée refusée');
    const [, owner, name, kind, revision, ...rest] = url.pathname.split('/');
    if (!owner || !name || (kind !== 'resolve' && kind !== 'blob') || !revision || rest.length === 0) {
      throw invalid('URL de fichier attendue (…/resolve/<révision>/<fichier>.gguf)');
    }
    return { repo: checkRepo(`${owner}/${name}`), file: checkFile(rest.join('/')), revision: checkRevision(revision) };
  }
  return { repo: checkRepo(input.repo), file: checkFile(input.file), revision: checkRevision(input.revision ?? 'main') };
}

/**
 * Identifiant d'un GGUF ajouté : dépôt et chemin complet du fichier en minuscules (`/` → `--`),
 * tronqués, suivis de 8 caractères de l'empreinte de `dépôt/fichier` exact : deux fichiers
 * distincts (casse, dossier, troncature) n'ont jamais le même identifiant.
 */
export function customModelId(ref: Pick<HfRef, 'repo' | 'file'>): string {
  const hash = createHash('sha256').update(`${ref.repo}/${ref.file}`).digest('hex').slice(0, 8);
  const slug = `${ref.repo}/${ref.file.replace(/\.gguf$/i, '')}`
    .toLowerCase()
    .replaceAll('/', '--')
    .replace(/[^a-z0-9._-]/g, '-')
    .slice(0, 118)
    .replace(/[-._]+$/, '');
  return `${slug}-${hash}`;
}

const resolveUrl = (repo: string, revision: string, file: string) => `${HF_ORIGIN}/${repo}/resolve/${revision}/${file}`;

export interface InstalledModel extends LocalModelRef {
  label: string;
  repo: string;
  revision: string;
  /** Chemin dans le dépôt. */
  hfFile: string;
  sizeBytes: number | null;
  sha256: string | null;
  /** `hf` : métadonnées LFS du dépôt ; `computed` : calculé au téléchargement (dépôt sans LFS). */
  shaSource: 'hf' | 'computed';
  license: string | null;
  source: 'recommended' | 'custom';
}

const CUSTOM_ID_RE = /^(?=.*--)[a-z0-9][a-z0-9._-]{0,127}$/;

const customSchema = z.object({
  id: z.string().regex(CUSTOM_ID_RE),
  file: z.string().regex(/^[a-z0-9][a-z0-9._-]{0,127}\.gguf$/),
  label: z.string(),
  repo: z.string(),
  revision: z.string(),
  hfFile: z.string(),
  sizeBytes: z.number().nullable(),
  sha256: z.string().regex(/^[0-9a-f]{64}$/).nullable(),
  shaSource: z.enum(['hf', 'computed']),
  license: z.string().nullable(),
  source: z.literal('custom'),
});

interface Target {
  /** Folder of the file: `<modelsDir>/llm` or `<modelsDir>/embedding`. */
  dir: string;
  id: string;
  file: string;
  label: string;
  repo: string;
  revision: string;
  hfFile: string;
  sizeBytes: number | null;
  sha256: string | null;
  license: string | null;
  source: 'recommended' | 'custom';
}

interface Active {
  controller: AbortController;
  progress: LocalDownloadProgress;
  /** Connu une fois les métadonnées lues. */
  target: Target | null;
  done: Promise<unknown>;
}

export interface LocalStoreDeps {
  fetch?: typeof fetch;
  /** Espace libre (tests : disque simulé). */
  statfs?: (dir: string) => Promise<{ bavail: number | bigint; bsize: number | bigint }>;
  /** Modèles recommandés (défaut : `LOCAL_MODELS`). */
  catalog?: readonly LocalModelEntry[];
  /** Embedding models (default `EMBEDDING_MODELS`), files in `<modelsDir>/embedding/`. */
  embeddingCatalog?: readonly EmbeddingModelEntry[];
  onProgress?: (progress: LocalDownloadProgress) => void;
  now?: () => number;
}

export class LocalModelStore {
  readonly dir: string;
  readonly embeddingDir: string;
  private readonly fetch: typeof fetch;
  private readonly statfs: NonNullable<LocalStoreDeps['statfs']>;
  private readonly catalog: readonly LocalModelEntry[];
  private readonly embeddingCatalog: readonly EmbeddingModelEntry[];
  private readonly onProgress: (p: LocalDownloadProgress) => void;
  private readonly now: () => number;
  private readonly active = new Map<string, Active>();
  private manifestLock: Promise<void> = Promise.resolve();

  constructor(modelsDir: string, deps: LocalStoreDeps = {}) {
    this.dir = join(modelsDir, LLM_SUBDIR);
    this.embeddingDir = join(modelsDir, EMBEDDING_SUBDIR);
    this.fetch = deps.fetch ?? ((...args) => globalThis.fetch(...args));
    this.statfs = deps.statfs ?? ((dir) => statfs(dir, { bigint: true }));
    this.catalog = deps.catalog ?? LOCAL_MODELS;
    this.embeddingCatalog = deps.embeddingCatalog ?? EMBEDDING_MODELS;
    this.onProgress = deps.onProgress ?? (() => {});
    this.now = deps.now ?? Date.now;
  }

  /** Modèles présents : recommandés dont le fichier a la taille attendue, et GGUF ajoutés. */
  installed(): InstalledModel[] {
    const recommended = this.catalog
      .filter((m) => this.hasFile(m.file, m.sizeBytes))
      .map((m): InstalledModel => ({ ...fromEntry(m, this.dir), shaSource: 'hf' }));
    return [...recommended, ...this.readManifest().filter((m) => this.hasFile(m.file, m.sizeBytes))];
  }

  find(id: string): InstalledModel | undefined {
    return this.installed().find((m) => m.id === id);
  }

  /**
   * Modèle qui tient `local_simple` : celui choisi (`models.local.model`) s'il est installé,
   * sinon le modèle recommandé du palier (éventuellement absent : état `absent`).
   */
  localSimple(tier: ActiveTierId, chosen: string | null): LocalModelRef {
    const own = chosen !== null ? this.find(chosen) : undefined;
    if (own) return { id: own.id, file: own.file };
    const entry = LOCAL_MODELS.find((m) => m.id === TIERS[tier].model)!;
    return { id: entry.id, file: entry.file };
  }

  /** Bibliothèque affichée : recommandés pour ce matériel, puis GGUF ajoutés. */
  library(hw: HardwareInfo, prefs: TierPrefs): LocalLibraryEntry[] {
    const installed = new Set(this.installed().map((m) => m.id));
    const recommended = libraryFor(hw, prefs)
      .filter((m) => this.catalog.some((c) => c.id === m.id))
      .concat(
        // Catalogue injecté (tests) : entrées hors du tableau des paliers.
        this.catalog
          .filter((c) => !LOCAL_MODELS.some((m) => m.id === c.id))
          .map((c) => ({ ...c, tiers: [], recommended: false, fits: hw.ramGb >= c.minRamGb })),
      )
      .map(
        (m): LocalLibraryEntry => ({
          id: m.id,
          label: m.label,
          repo: m.repo,
          revision: m.revision,
          file: m.file,
          sizeBytes: m.sizeBytes,
          sha256: m.sha256,
          license: m.license,
          source: 'recommended',
          tiers: m.tiers,
          recommended: m.recommended,
          fits: m.fits,
          installed: installed.has(m.id),
          verified: installed.has(m.id),
          download: this.active.get(m.id)?.progress ?? null,
        }),
      );
    const listed = this.readManifest();
    // GGUF ajoutés en cours de premier téléchargement.
    for (const a of this.active.values()) {
      if (a.target?.source === 'custom' && !listed.some((m) => m.id === a.target!.id)) {
        listed.push({ ...a.target, shaSource: a.target.sha256 ? 'hf' : 'computed' });
      }
    }
    const custom = listed.map(
      (m): LocalLibraryEntry => ({
        id: m.id,
        label: m.label,
        repo: m.repo,
        revision: m.revision,
        file: m.hfFile,
        sizeBytes: m.sizeBytes,
        sha256: m.sha256,
        license: m.license,
        source: 'custom',
        tiers: [],
        recommended: false,
        fits: m.sizeBytes === null || m.sizeBytes < hw.ramGb * 1024 ** 3 * 0.75,
        installed: installed.has(m.id),
        verified: installed.has(m.id) && m.shaSource === 'hf',
        download: this.active.get(m.id)?.progress ?? null,
      }),
    );
    const { detectedTier } = selectTier(hw, prefs);
    const embeddingDefault = this.embeddingCatalog.find((m) => m.tier.includes(detectedTier))?.id;
    const embedding = this.embeddingCatalog.map(
      (m): LocalLibraryEntry => ({
        id: m.id,
        label: m.label,
        repo: m.repo,
        revision: m.revision,
        file: m.file,
        sizeBytes: m.sizeBytes,
        sha256: m.sha256,
        license: m.license,
        source: 'recommended',
        tiers: ACTIVE_TIERS.filter((t) => m.tier.includes(t)),
        recommended: m.id === embeddingDefault,
        fits: true,
        installed: this.hasFile(m.file, m.sizeBytes, this.embeddingDir),
        verified: this.hasFile(m.file, m.sizeBytes, this.embeddingDir),
        download: this.active.get(m.id)?.progress ?? null,
        group: 'embedding',
      }),
    );
    return [...recommended, ...embedding, ...custom];
  }

  /** Espace libre du dossier des modèles, en octets (`null` : inconnu). */
  async freeBytes(dir = this.dir): Promise<number | null> {
    try {
      await mkdir(dir, { recursive: true });
      const s = await this.statfs(dir);
      return Number(BigInt(s.bavail) * BigInt(s.bsize));
    } catch {
      return null;
    }
  }

  /**
   * Lance un téléchargement demandé par l'utilisateur et rend la main ; la suite arrive par
   * `onProgress`. Référence invalide ou téléchargement déjà en cours : levée tout de suite.
   */
  start(params: LocalDownloadParams): { id: string } {
    const { id } = this.begin(params);
    return { id };
  }

  /** Télécharge et attend la fin. */
  download(params: LocalDownloadParams): Promise<InstalledModel> {
    return this.begin(params).run;
  }

  private begin(params: LocalDownloadParams): { id: string; run: Promise<InstalledModel> } {
    const { id, prepare } = this.plan(params);
    if (this.active.has(id)) throw new LocalStoreError('busy', 'téléchargement déjà en cours');
    const active: Active = {
      controller: new AbortController(),
      progress: { id, state: 'downloading', receivedBytes: 0, totalBytes: null },
      target: null,
      done: Promise.resolve(),
    };
    this.active.set(id, active);
    const run = this.run(id, prepare, active);
    active.done = run.catch(() => {});
    return { id, run };
  }

  /** Arrête un téléchargement ; le fichier partiel est gardé pour une reprise. */
  cancel(id: string): boolean {
    const active = this.active.get(id);
    if (!active) return false;
    active.controller.abort(new LocalStoreError('network', 'annulé'));
    return true;
  }

  /** Supprime un modèle (fichier, fichier partiel, fiche) ; arrête d'abord son téléchargement. */
  async delete(id: string): Promise<boolean> {
    const active = this.active.get(id);
    if (active) {
      this.cancel(id);
      await active.done;
    }
    const custom = this.readManifest();
    const own = custom.find((m) => m.id === id);
    const embedding = this.embeddingCatalog.find((m) => m.id === id);
    const dir = embedding ? this.embeddingDir : this.dir;
    // GGUF ajouté dont le premier téléchargement n'a pas abouti : seul son fichier partiel existe.
    const file =
      embedding?.file ?? this.catalog.find((m) => m.id === id)?.file ?? own?.file ?? (CUSTOM_ID_RE.test(id) ? `${id}.gguf` : undefined);
    if (!file) return false;
    let removed = false;
    for (const name of [file, `${file}.part`, `${file}.part.json`]) {
      const path = join(dir, name);
      if (existsSync(path)) {
        await rm(path, { force: true });
        removed = true;
      }
    }
    if (own) {
      await this.updateManifest((models) => models.filter((m) => m.id !== id));
      removed = true;
    }
    return removed;
  }

  private plan(params: LocalDownloadParams): { id: string; prepare: (signal: AbortSignal) => Promise<Target> } {
    if ('id' in params) {
      const embedding = this.embeddingCatalog.find((m) => m.id === params.id);
      if (embedding) return { id: embedding.id, prepare: async () => fromEntry(embedding, this.embeddingDir) };
      const entry = this.catalog.find((m) => m.id === params.id);
      if (!entry) {
        const own = this.readManifest().find((m) => m.id === params.id);
        if (!own) throw new LocalStoreError('not_found', 'modèle inconnu');
        // Reprise d'un GGUF ajouté : mêmes métadonnées, même commit.
        return { id: own.id, prepare: async () => ({ ...own, dir: this.dir }) };
      }
      return { id: entry.id, prepare: async () => fromEntry(entry, this.dir) };
    }
    const ref = parseHfRef(params);
    const id = customModelId(ref);
    if (this.catalog.some((m) => m.id === id) || this.embeddingCatalog.some((m) => m.id === id)) throw invalid('identifiant réservé');
    return { id, prepare: (signal) => this.describe(ref, id, signal) };
  }

  /** Métadonnées d'un GGUF ajouté : commit épinglé, taille, SHA-256 LFS, licence. */
  private async describe(ref: HfRef, id: string, signal: AbortSignal): Promise<Target> {
    const url = `${HF_ORIGIN}/api/models/${ref.repo}/revision/${ref.revision}?blobs=true`;
    const response = await this.get(url, {}, signal);
    if (response.status === 401 || response.status === 403) throw new LocalStoreError('gated', 'dépôt privé ou soumis à conditions');
    if (!response.ok) throw new LocalStoreError(response.status === 404 ? 'not_found' : 'network', `dépôt introuvable (${response.status})`);
    const info = z
      .object({
        sha: z.string(),
        gated: z.union([z.boolean(), z.string()]).optional(),
        cardData: z.object({ license: z.unknown().optional() }).passthrough().nullish(),
        siblings: z.array(z.object({ rfilename: z.string(), size: z.number().optional(), lfs: z.object({ sha256: z.string(), size: z.number() }).optional() })),
      })
      .safeParse(await response.json().catch(() => null));
    if (!info.success || !COMMIT_RE.test(info.data.sha)) throw new LocalStoreError('not_found', 'réponse du dépôt illisible');
    if (info.data.gated !== undefined && info.data.gated !== false) throw new LocalStoreError('gated', 'dépôt soumis à conditions (identifiants requis)');
    const sibling = info.data.siblings.find((s) => s.rfilename === ref.file);
    if (!sibling) throw new LocalStoreError('not_found', 'fichier absent du dépôt');
    const sha = sibling.lfs?.sha256;
    const sizeBytes = sibling.lfs?.size ?? sibling.size;
    if (sizeBytes === undefined) throw new LocalStoreError('unknown_size', 'taille du fichier inconnue');
    const license = info.data.cardData?.license;
    return {
      dir: this.dir,
      id,
      file: `${id}.gguf`,
      label: ref.file.split('/').pop()!.replace(/\.gguf$/i, ''),
      repo: ref.repo,
      revision: info.data.sha,
      hfFile: ref.file,
      sizeBytes,
      sha256: sha && /^[0-9a-f]{64}$/.test(sha) ? sha : null,
      license: typeof license === 'string' ? license : null,
      source: 'custom',
    };
  }

  private async run(id: string, prepare: (signal: AbortSignal) => Promise<Target>, active: Active): Promise<InstalledModel> {
    const { signal } = active.controller;
    const emit = (p: Partial<LocalDownloadProgress>) => {
      active.progress = { ...active.progress, ...p };
      this.onProgress({ ...active.progress });
    };
    try {
      const target = await prepare(signal);
      active.target = target;
      active.progress.totalBytes = target.sizeBytes;
      const installed = await this.fetchFile(target, signal, emit);
      if (target.source === 'custom') {
        await this.updateManifest((models) => [...models.filter((m) => m.id !== id), { ...installed, source: 'custom' }]);
      }
      emit({ state: 'done', receivedBytes: installed.sizeBytes ?? active.progress.receivedBytes, totalBytes: installed.sizeBytes });
      return installed;
    } catch (e) {
      if (signal.aborted) {
        emit({ state: 'cancelled' });
        throw signal.reason instanceof LocalStoreError ? signal.reason : new LocalStoreError('network', 'annulé');
      }
      const error =
        e instanceof LocalStoreError
          ? e
          : isDiskFull(e)
            ? new LocalStoreError('disk_full', 'disque plein pendant l’écriture')
            : new LocalStoreError('io', String((e as Error)?.message ?? e));
      if (!(e instanceof LocalStoreError)) log.warn('téléchargement du modèle local :', e);
      emit({ state: 'error', error: error.code });
      throw error;
    } finally {
      this.active.delete(id);
    }
  }

  private async fetchFile(
    target: Target,
    signal: AbortSignal,
    emit: (p: Partial<LocalDownloadProgress>) => void,
  ): Promise<InstalledModel> {
    await mkdir(target.dir, { recursive: true });
    const finalPath = join(target.dir, target.file);
    const partPath = `${finalPath}.part`;
    const metaPath = `${partPath}.json`;
    const result = (sha256: string | null, shaSource: InstalledModel['shaSource'], sizeBytes: number | null): InstalledModel => ({
      id: target.id,
      file: target.file,
      label: target.label,
      repo: target.repo,
      revision: target.revision,
      hfFile: target.hfFile,
      sizeBytes,
      sha256,
      shaSource,
      license: target.license,
      source: target.source,
    });
    // Fichier valide déjà là : jamais écrasé ni retéléchargé ; d'une autre provenance (autre
    // commit ou autre fichier du dépôt) : refusé, l'utilisateur le supprime d'abord.
    if (target.source === 'recommended') {
      if (target.sizeBytes !== null && target.sha256 !== null && this.hasFile(target.file, target.sizeBytes, target.dir)) {
        return result(target.sha256, 'hf', target.sizeBytes);
      }
    } else {
      const own = this.readManifest().find((m) => m.id === target.id);
      if (own && this.hasFile(own.file, own.sizeBytes)) {
        const same = own.repo === target.repo && own.hfFile === target.hfFile && own.revision === target.revision;
        if (same && (target.sha256 === null || own.sha256 === target.sha256)) return { ...own };
        throw new LocalStoreError('exists', 'déjà installé depuis un autre commit : à supprimer avant de le remplacer');
      }
    }
    // Fichier présent sans fiche correspondante : jamais écrasé ; adopté seulement si son
    // empreinte est celle attendue.
    if (existsSync(finalPath)) {
      if (target.sha256 !== null && this.hasFile(target.file, target.sizeBytes, target.dir)) {
        const hash = createHash('sha256');
        await hashFile(finalPath, hash);
        if (hash.digest('hex') === target.sha256) return result(target.sha256, 'hf', target.sizeBytes);
      }
      throw new LocalStoreError('exists', 'un fichier du même nom existe déjà : à supprimer avant de télécharger');
    }

    // Reprise seulement si le fichier partiel vient du même commit et du même contenu attendu.
    const meta = { revision: target.revision, sha256: target.sha256, sizeBytes: target.sizeBytes };
    let offset = 0;
    if (existsSync(partPath)) {
      const previous = await readFile(metaPath, 'utf8').then(JSON.parse, () => null);
      offset = JSON.stringify(previous) === JSON.stringify(meta) ? statSync(partPath).size : -1;
      if (target.sizeBytes !== null && offset > target.sizeBytes) offset = -1;
      // Sans empreinte attendue, un fichier partiel n'est jamais repris (rien ne le vérifierait).
      if (target.sha256 === null) offset = -1;
      if (offset < 0) {
        await rm(partPath, { force: true });
        offset = 0;
      }
    }
    await writeFile(metaPath, JSON.stringify(meta));

    if (target.sizeBytes !== null) {
      const free = await this.freeBytes(target.dir);
      // Les autres téléchargements en cours ont déjà besoin de leur reste.
      let pending = 0;
      for (const [id, other] of this.active) {
        if (id !== target.id && other.target?.sizeBytes) pending += Math.max(0, other.target.sizeBytes - other.progress.receivedBytes);
      }
      if (free !== null && free < target.sizeBytes - offset + pending + DISK_MARGIN_BYTES) {
        throw new LocalStoreError('disk_full', 'espace disque insuffisant');
      }
    }

    let hash = createHash('sha256');
    if (offset > 0) await hashFile(partPath, hash);
    let received = offset;
    emit({ state: 'downloading', receivedBytes: received, totalBytes: target.sizeBytes });

    const complete = target.sizeBytes !== null && offset === target.sizeBytes;
    if (!complete) {
      const response = await this.get(resolveUrl(target.repo, target.revision, target.hfFile), offset > 0 ? { range: `bytes=${offset}-` } : {}, signal);
      if (response.status === 401 || response.status === 403) throw new LocalStoreError('gated', 'fichier soumis à conditions');
      if (response.status === 404) throw new LocalStoreError('not_found', 'fichier introuvable');
      let append = false;
      if (response.status === 206 && offset > 0) {
        const start = /^bytes (\d+)-/.exec(response.headers.get('content-range') ?? '')?.[1];
        if (Number(start) !== offset) throw new LocalStoreError('network', 'reprise refusée par le serveur');
        append = true;
      } else if (response.status !== 200) {
        throw new LocalStoreError('network', `réponse inattendue (${response.status})`);
      }
      if (!append && offset > 0) {
        // Le serveur renvoie tout le fichier : on repart de zéro.
        hash = createHash('sha256');
        received = 0;
        emit({ receivedBytes: 0 });
      }
      if (!response.body) throw new LocalStoreError('network', 'réponse vide');
      received = await this.writeBody(response.body, partPath, append, hash, received, target.sizeBytes, signal, emit);
    }

    emit({ state: 'verifying', receivedBytes: received });
    return this.finish(target, partPath, metaPath, finalPath, received, hash.digest('hex'), result);
  }

  private async finish(
    target: Target,
    partPath: string,
    metaPath: string,
    finalPath: string,
    received: number,
    sha256: string,
    result: (sha256: string | null, shaSource: InstalledModel['shaSource'], sizeBytes: number | null) => InstalledModel,
  ): Promise<InstalledModel> {
    const discard = async () => {
      await rm(partPath, { force: true });
      await rm(metaPath, { force: true });
    };
    if (target.sizeBytes !== null && received !== target.sizeBytes) {
      await discard();
      throw new LocalStoreError('size_mismatch', 'taille du fichier inattendue');
    }
    if (target.sha256 !== null && sha256 !== target.sha256) {
      await discard();
      throw new LocalStoreError('checksum_mismatch', 'empreinte SHA-256 différente de celle du dépôt');
    }
    await rename(partPath, finalPath);
    await rm(metaPath, { force: true });
    return result(sha256, target.sha256 !== null ? 'hf' : 'computed', received);
  }

  private async writeBody(
    body: ReadableStream<Uint8Array>,
    partPath: string,
    append: boolean,
    hash: Hash,
    start: number,
    expected: number | null,
    signal: AbortSignal,
    emit: (p: Partial<LocalDownloadProgress>) => void,
  ): Promise<number> {
    const handle = await open(partPath, append ? 'a' : 'w');
    let received = start;
    let lastEmit = 0;
    try {
      for await (const chunk of body as unknown as AsyncIterable<Uint8Array>) {
        signal.throwIfAborted();
        received += chunk.byteLength;
        if (expected !== null && received > expected) throw new LocalStoreError('size_mismatch', 'fichier plus grand qu’annoncé');
        hash.update(chunk);
        await handle.write(chunk);
        const now = this.now();
        if (now - lastEmit >= PROGRESS_INTERVAL_MS) {
          lastEmit = now;
          emit({ receivedBytes: received });
        }
      }
      signal.throwIfAborted();
    } catch (e) {
      if (e instanceof LocalStoreError && e.code === 'size_mismatch') {
        await handle.close();
        await rm(partPath, { force: true });
        await rm(`${partPath}.json`, { force: true });
        throw e;
      }
      throw e;
    } finally {
      await handle.close().catch(() => {});
    }
    return received;
  }

  /**
   * GET sans identifiants ni cookies, redirections suivies à la main : seulement vers
   * Hugging Face et ses CDN, en https, au plus 5 fois.
   */
  private async get(url: string, headers: Record<string, string>, signal: AbortSignal): Promise<Response> {
    let current = new URL(url);
    for (let hop = 0; ; hop++) {
      if (!isAllowedHfHost(current)) throw new LocalStoreError('forbidden_host', `hôte refusé : ${current.host}`);
      let response: Response;
      try {
        response = await this.fetch(current.toString(), { headers: { ...headers, 'user-agent': 'ifa' }, redirect: 'manual', credentials: 'omit', signal });
      } catch (e) {
        if (signal.aborted) throw e;
        throw new LocalStoreError('network', 'Hugging Face injoignable');
      }
      if (response.status < 300 || response.status >= 400) return response;
      await response.body?.cancel().catch(() => {});
      const location = response.headers.get('location');
      if (!location || hop >= MAX_REDIRECTS) throw new LocalStoreError('network', 'redirection invalide');
      try {
        current = new URL(location, current);
      } catch {
        throw new LocalStoreError('forbidden_host', 'redirection illisible');
      }
    }
  }

  private hasFile(file: string, size: number | null, dir = this.dir): boolean {
    try {
      const s = statSync(join(dir, file));
      return s.isFile() && (size === null || s.size === size);
    } catch {
      return false;
    }
  }

  private readManifest(): InstalledModel[] {
    let raw: unknown;
    try {
      raw = JSON.parse(readFileSync(join(this.dir, MANIFEST), 'utf8'));
    } catch {
      return [];
    }
    const list = z.object({ models: z.array(z.unknown()) }).safeParse(raw);
    if (!list.success) return [];
    return list.data.models.flatMap((m) => {
      const parsed = customSchema.safeParse(m);
      return parsed.success ? [parsed.data] : [];
    });
  }

  /** Lecture-modification-écriture du manifeste, une à la fois ; fichier temporaire unique. */
  private updateManifest(change: (models: InstalledModel[]) => InstalledModel[]): Promise<void> {
    const next = this.manifestLock.then(async () => {
      const models = change(this.readManifest());
      await mkdir(this.dir, { recursive: true });
      const path = join(this.dir, MANIFEST);
      const tmp = `${path}.${process.pid}.${randomUUID()}.tmp`;
      try {
        await writeFile(tmp, JSON.stringify({ models }, null, 2));
        await rename(tmp, path);
      } catch (e) {
        await rm(tmp, { force: true });
        throw e;
      }
    });
    this.manifestLock = next.catch(() => {});
    return next;
  }
}

function fromEntry(m: LocalModelEntry | EmbeddingModelEntry, dir: string): Target {
  return {
    dir,
    id: m.id,
    file: m.file,
    label: m.label,
    repo: m.repo,
    revision: m.revision,
    hfFile: m.file,
    sizeBytes: m.sizeBytes,
    sha256: m.sha256,
    license: m.license,
    source: 'recommended',
  };
}

/** GitHub hosts serving the voice pack (release assets and raw files, redirects included). */
const GITHUB_HOSTS = new Set(['github.com', 'objects.githubusercontent.com', 'release-assets.githubusercontent.com', 'raw.githubusercontent.com']);

/** Hosts a pinned model may come from: Hugging Face and its CDNs, or GitHub; https, default port, no credentials. */
export function isAllowedModelHost(url: URL): boolean {
  if (isAllowedHfHost(url)) return true;
  return url.protocol === 'https:' && !url.username && !url.password && !url.port && GITHUB_HOSTS.has(url.hostname.toLowerCase());
}

export interface VerifiedDownloadOptions {
  url: string;
  dest: string;
  sha256: string;
  /** Expected size: more bytes abort the download. */
  sizeBytes: number | null;
  signal: AbortSignal;
  onProgress(p: { received: number; total: number | null }): void;
  fetch?: typeof fetch;
  /** No byte for this long ends the download as `network` (the partial stays for a resume). */
  stallMs?: number;
}

/** A stalled connection gives up after this long without a byte (undici's own limit is 300 s). */
export const STALL_MS = 30_000;

/** A write the disk refused for lack of space. */
const isDiskFull = (e: unknown): boolean => (e as NodeJS.ErrnoException | null)?.code === 'ENOSPC';

/**
 * Downloads a file whose SHA-256 is known in advance. Every hop (redirects followed by hand)
 * must be an allowed host ([`isAllowedModelHost`]); the body goes to `<dest>.partial`, resumed
 * with `Range` when it exists, hashed as it streams (the kept part is re-hashed first). A body
 * over `sizeBytes` or a hash mismatch deletes the partial; a short body keeps it for a resume.
 * On a match the partial is renamed to `dest`, so `dest` only ever holds verified bytes.
 */
export async function downloadVerified(opts: VerifiedDownloadOptions): Promise<void> {
  // The owner's cancel, or no byte for `stallMs`: either aborts the request and the body.
  const live = new AbortController();
  const cancel = () => live.abort(opts.signal.reason);
  if (opts.signal.aborted) cancel();
  opts.signal.addEventListener('abort', cancel, { once: true });
  let stall: ReturnType<typeof setTimeout> | undefined;
  const kick = () => {
    clearTimeout(stall);
    stall = setTimeout(() => live.abort(new LocalStoreError('network', 'aucun octet reçu')), opts.stallMs ?? STALL_MS);
  };
  try {
    await fetchVerified(opts, live.signal, kick);
  } finally {
    clearTimeout(stall);
    opts.signal.removeEventListener('abort', cancel);
  }
}

async function fetchVerified(opts: VerifiedDownloadOptions, signal: AbortSignal, kick: () => void): Promise<void> {
  const { dest, sizeBytes } = opts;
  const fetchImpl = opts.fetch ?? ((...args) => globalThis.fetch(...args));
  const partial = `${dest}.partial`;
  const discard = () => rm(partial, { force: true });
  let offset = 0;
  try {
    offset = statSync(partial).size;
  } catch {
    offset = 0;
  }
  if (sizeBytes !== null && offset > sizeBytes) {
    await discard();
    offset = 0;
  }
  let hash = createHash('sha256');
  if (offset > 0) await hashFile(partial, hash);
  let received = offset;
  opts.onProgress({ received, total: sizeBytes });

  if (sizeBytes === null || offset < sizeBytes) {
    let current: URL;
    try {
      current = new URL(opts.url);
    } catch {
      throw new LocalStoreError('forbidden_host', 'URL illisible');
    }
    let response: Response;
    kick();
    for (let hop = 0; ; hop++) {
      if (!isAllowedModelHost(current)) throw new LocalStoreError('forbidden_host', `hôte refusé : ${current.host}`);
      try {
        response = await fetchImpl(current.toString(), {
          // `identity`: byte ranges and sizes are those of the file itself.
          headers: { 'user-agent': 'ifa', 'accept-encoding': 'identity', ...(offset > 0 ? { range: `bytes=${offset}-` } : {}) },
          redirect: 'manual',
          credentials: 'omit',
          signal,
        });
      } catch (e) {
        if (signal.aborted) throw signal.reason ?? e;
        throw new LocalStoreError('network', 'hôte injoignable');
      }
      if (response.status < 300 || response.status >= 400) break;
      await response.body?.cancel().catch(() => {});
      const location = response.headers.get('location');
      if (!location || hop >= MAX_REDIRECTS) throw new LocalStoreError('network', 'redirection invalide');
      try {
        current = new URL(location, current);
      } catch {
        throw new LocalStoreError('forbidden_host', 'redirection illisible');
      }
    }
    signal.throwIfAborted();
    if (response.status === 404) throw new LocalStoreError('not_found', 'fichier introuvable');
    let append = false;
    if (response.status === 206 && offset > 0) {
      const start = /^bytes (\d+)-/.exec(response.headers.get('content-range') ?? '')?.[1];
      if (Number(start) !== offset) throw new LocalStoreError('network', 'reprise refusée par le serveur');
      append = true;
    } else if (response.status !== 200) {
      throw new LocalStoreError('network', `réponse inattendue (${response.status})`);
    }
    if (!append && offset > 0) {
      // The server sends the whole file: start again.
      hash = createHash('sha256');
      received = 0;
    }
    if (!response.body) throw new LocalStoreError('network', 'réponse vide');
    const handle = await open(partial, append ? 'a' : 'w');
    try {
      for await (const chunk of response.body as unknown as AsyncIterable<Uint8Array>) {
        signal.throwIfAborted();
        kick();
        received += chunk.byteLength;
        if (sizeBytes !== null && received > sizeBytes) throw new LocalStoreError('size_mismatch', 'fichier plus grand qu’annoncé');
        hash.update(chunk);
        await handle.write(chunk);
        opts.onProgress({ received, total: sizeBytes });
      }
      signal.throwIfAborted();
    } catch (e) {
      // A full disk: the large partial goes, so the space comes back.
      const full = isDiskFull(e);
      if (full || (e instanceof LocalStoreError && e.code === 'size_mismatch')) {
        await handle.close().catch(() => {});
        await discard();
      }
      if (full) throw new LocalStoreError('disk_full', 'disque plein pendant l’écriture');
      // The body stream ends with an abort error: the stall or the cancel says why.
      if (signal.aborted) throw signal.reason ?? e;
      throw e;
    } finally {
      await handle.close().catch(() => {});
    }
    if (sizeBytes !== null && received < sizeBytes) throw new LocalStoreError('network', 'téléchargement interrompu');
  }

  if (hash.digest('hex') !== opts.sha256.toLowerCase()) {
    await discard();
    throw new LocalStoreError('hash_mismatch', 'empreinte SHA-256 différente de celle épinglée');
  }
  await rename(partial, dest);
}

async function hashFile(path: string, hash: Hash): Promise<void> {
  for await (const chunk of createReadStream(path)) hash.update(chunk as Buffer);
}
