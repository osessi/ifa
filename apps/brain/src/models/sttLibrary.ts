import { statSync } from 'node:fs';
import { rm, statfs } from 'node:fs/promises';
import { join } from 'node:path';
import { sttDownloadId, type HardwareInfo, type LocalDownloadProgress, type SttError, type SttLibrary, type SttModelEntry, type SttUse } from '@ifa/protocol';
import modelsJson from '../../../../scripts/models.json' with { type: 'json' };
import sttJson from '../../../../scripts/stt-models.json' with { type: 'json' };
import type { SettingsReader } from '../tools/types.js';
import { VOICE_PACK_IDS, VoicePack, voicePackEntries, type VoicePackDeps, type VoicePackEntry } from './voicePack.js';
import type { TierPrefs } from './local/tiers.js';

/**
 * Transcription model library (`scripts/stt-models.json`, files pinned in `scripts/models.json`):
 * what each model offers on this machine, the recommendation per use, download on the owner's
 * click, deletion and the choice per use. The core loads the chosen model (`ifa_voice::library`)
 * and checks every file against the same pins. « Ifa » commands stay on the voice pack's whisper.
 *
 * Catalog fields, recommendation rules and the per-language figures come from Handy's model
 * catalog (MIT, docs/third-party-origins.md); speeds and memory on Intel were measured for Ifa.
 */

export interface SttCatalogModel {
  id: string;
  label: string;
  engine: 'sherpa' | 'whisper';
  kind: string;
  files: Record<string, string>;
  languages: string[];
  streaming: boolean;
  timestamps: boolean;
  licence: string;
  use: 'product' | 'personal';
  params: string;
  ramMb: number | null;
  werFr: number | null;
  werEn: number | null;
  speedIntel: number | null;
  speedReference: number | null;
  uses: SttUse[];
}

type RawModel = Omit<SttCatalogModel, 'languages' | 'uses'> & { languages: string[] | string; uses: string[] };
const raw = sttJson as unknown as { languageSets: Record<string, string[]>; models: RawModel[] };

export const STT_MODELS: readonly SttCatalogModel[] = raw.models.map((m) => ({
  ...m,
  languages: typeof m.languages === 'string' ? raw.languageSets[m.languages]! : m.languages,
  uses: m.uses as SttUse[],
}));

const PINS: VoicePackEntry[] = (modelsJson as Array<Partial<VoicePackEntry> & { id: string }>)
  .filter((e): e is VoicePackEntry => typeof e.url === 'string' && typeof e.sizeBytes === 'number' && typeof e.file === 'string')
  .map(({ id, url, file, sha256, sizeBytes }) => ({ id, url, file, sha256, sizeBytes }));

/** Settings keys of the owner's choice per use (a catalog model id). */
export const STT_CHOICE_KEYS: Record<SttUse, string> = { dictation: 'transcription.dictation', meetings: 'transcription.meetings' };

export type MachineClass = 'apple_silicon' | 'intel_mac' | 'windows' | 'linux';

export function machineClass(hw: Pick<HardwareInfo, 'os' | 'appleSilicon'>): MachineClass {
  if (hw.os === 'macos') return hw.appleSilicon ? 'apple_silicon' : 'intel_mac';
  return hw.os;
}

/** sherpa-onnx is linked on macOS only until the Windows same-process CI job passes (step 12, A4). */
const SHERPA_OS: readonly HardwareInfo['os'][] = ['macos'];

export const runtimeAvailable = (m: SttCatalogModel, os: HardwareInfo['os']): boolean => m.engine === 'whisper' || SHERPA_OS.includes(os);

/** Speed here: measured on an Intel Mac, else the reference CPU's (a mid-range laptop, below any Apple Silicon). */
export function speedOn(m: SttCatalogModel, cls: MachineClass): { x: number | null; measured: boolean } {
  if (cls === 'intel_mac' && m.speedIntel !== null) return { x: m.speedIntel, measured: true };
  return { x: m.speedReference, measured: false };
}

/** A model may take at most this share of the machine's memory. */
const RAM_SHARE = 0.3;
/** Dictation answers right after the key is released: at least this many times real time. */
const DICTATION_MIN_X = 3;
/** Meetings are transcribed after the recording: real time is enough. */
const MEETINGS_MIN_X = 1;
/** Live text needs headroom over real time. */
export const LIVE_MIN_X = 2;
/** Word error rates this close to the best count as equal: the faster model wins. */
const WER_TIE = 1;

export const fitsMemory = (m: SttCatalogModel, ramGb: number): boolean => m.ramMb === null || m.ramMb <= ramGb * 1024 * RAM_SHARE;

const werFor = (m: SttCatalogModel, lang: string): number | null => (lang === 'fr' ? m.werFr : lang === 'en' ? m.werEn : null);

/**
 * The model recommended for `use` on this machine: product licence, engine available, French
 * (or `lang`) supported, fits in memory, fast enough; then the most accurate, the fastest
 * among those within a point of it. Whisper small when nothing qualifies.
 */
export function recommend(use: SttUse, hw: Pick<HardwareInfo, 'os' | 'appleSilicon' | 'ramGb'>, lang = 'fr', catalog: readonly SttCatalogModel[] = STT_MODELS): string {
  const cls = machineClass(hw);
  const minX = use === 'dictation' ? DICTATION_MIN_X : MEETINGS_MIN_X;
  const ok = catalog.filter((m) => {
    const x = speedOn(m, cls).x;
    return (
      m.use === 'product' &&
      !m.streaming &&
      m.uses.includes(use) &&
      m.languages.includes(lang) &&
      runtimeAvailable(m, hw.os) &&
      fitsMemory(m, hw.ramGb) &&
      werFor(m, lang) !== null &&
      x !== null &&
      x >= minX
    );
  });
  // Meetings need word times to place each speaker's words.
  const timed = use === 'meetings' && ok.some((m) => m.timestamps) ? ok.filter((m) => m.timestamps) : ok;
  if (timed.length === 0) return 'whisper_small';
  const best = Math.min(...timed.map((m) => werFor(m, lang)!));
  const close = timed.filter((m) => werFor(m, lang)! <= best + WER_TIE);
  close.sort((a, b) => speedOn(b, cls).x! - speedOn(a, cls).x!);
  return close[0]!.id;
}

export class SttLibraryError extends Error {
  constructor(readonly code: SttError) {
    super(code);
  }
}

export interface SttLibraryDeps extends Pick<VoicePackDeps, 'fetch' | 'statfs' | 'now'> {
  onProgress?: (p: LocalDownloadProgress) => void;
  /** A model finished downloading (the core may reload its choice). */
  onReady?: (id: string) => void;
  catalog?: readonly SttCatalogModel[];
  pins?: readonly VoicePackEntry[];
}

export class SttLibraryStore {
  private readonly catalog: readonly SttCatalogModel[];
  private readonly pins: readonly VoicePackEntry[];
  private readonly packs = new Map<string, VoicePack>();
  private readonly progress = new Map<string, LocalDownloadProgress>();
  private readonly statfs: NonNullable<VoicePackDeps['statfs']>;

  constructor(
    readonly dir: string,
    private readonly deps: SttLibraryDeps = {},
  ) {
    this.catalog = deps.catalog ?? STT_MODELS;
    this.pins = deps.pins ?? PINS;
    this.statfs = deps.statfs ?? ((d) => statfs(d, { bigint: true }));
  }

  private model(id: string): SttCatalogModel {
    const m = this.catalog.find((c) => c.id === id);
    if (!m) throw new SttLibraryError('unknown_model');
    return m;
  }

  private files(m: SttCatalogModel): VoicePackEntry[] {
    return Object.values(m.files).map((id) => this.pins.find((p) => p.id === id)!);
  }

  /** Present with its pinned size: the core checks the SHA-256 before loading (no hashing here). */
  private present(e: VoicePackEntry): boolean {
    const s = statSync(join(this.dir, e.file), { throwIfNoEntry: false });
    return s?.isFile() === true && s.size === e.sizeBytes;
  }

  installed(id: string): boolean {
    return this.files(this.model(id)).every((e) => this.present(e));
  }

  /** The whisper files the « Ifa » commands load for this profile. */
  private commandFiles(profile: TierPrefs['profile']): Set<string> {
    return new Set(voicePackEntries(profile, this.pins).filter((e) => !(VOICE_PACK_IDS as readonly string[]).includes(e.id)).map((e) => e.file));
  }

  /** The model serving `use`: the owner's choice when it is installed and runs here, else the recommendation. */
  chosen(use: SttUse, hw: HardwareInfo, settings: SettingsReader): string {
    const pick = settings.get(STT_CHOICE_KEYS[use]);
    const m = typeof pick === 'string' ? this.catalog.find((c) => c.id === pick) : undefined;
    if (m && m.uses.includes(use) && runtimeAvailable(m, hw.os) && this.installed(m.id)) return m.id;
    return recommend(use, hw, 'fr', this.catalog);
  }

  async list(hw: HardwareInfo, settings: SettingsReader, profile: TierPrefs['profile']): Promise<SttLibrary> {
    const cls = machineClass(hw);
    const commands = this.commandFiles(profile);
    const rec = { dictation: recommend('dictation', hw, 'fr', this.catalog), meetings: recommend('meetings', hw, 'fr', this.catalog) };
    const models: SttModelEntry[] = this.catalog.map((m) => {
      const files = this.files(m);
      const speed = speedOn(m, cls);
      return {
        id: m.id,
        label: m.label,
        engine: m.engine,
        languages: m.languages,
        streaming: m.streaming,
        licence: m.licence,
        use: m.use,
        params: m.params,
        sizeBytes: files.reduce((s, e) => s + e.sizeBytes, 0),
        missingBytes: files.reduce((s, e) => s + (this.present(e) ? 0 : e.sizeBytes), 0),
        ramMb: m.ramMb,
        werFr: m.werFr,
        werEn: m.werEn,
        speed,
        uses: m.uses,
        available: runtimeAvailable(m, hw.os),
        fits: fitsMemory(m, hw.ramGb),
        live: m.streaming && runtimeAvailable(m, hw.os) && speed.x !== null && speed.x >= LIVE_MIN_X,
        recommended: (['dictation', 'meetings'] as const).filter((u) => rec[u] === m.id),
        installed: files.every((e) => this.present(e)),
        commands: files.some((e) => commands.has(e.file)),
        download: this.progress.get(m.id) ?? null,
      };
    });
    return {
      models,
      chosen: { dictation: this.chosen('dictation', hw, settings), meetings: this.chosen('meetings', hw, settings) },
      freeBytes: await this.freeBytes(),
    };
  }

  /** Starts downloading a model's missing files; progress comes on `models.local.progress` (`stt:<id>`). */
  async download(id: string, hw: HardwareInfo, acceptPersonal = false): Promise<{ started: true }> {
    const m = this.model(id);
    if (!runtimeAvailable(m, hw.os)) throw new SttLibraryError('unavailable');
    if (m.use === 'personal' && !acceptPersonal) throw new SttLibraryError('personal_use');
    if ([...this.packs.values()].some((p) => p.isBusy())) throw new SttLibraryError('busy');
    const r = await this.pack(m).download('auto');
    if ('error' in r) throw new SttLibraryError(r.error);
    return { started: true };
  }

  cancel(id: string): boolean {
    return this.packs.get(id)?.cancel() ?? false;
  }

  /**
   * Deletes a model's files, except those another installed model or the voice pack uses; the
   * « Ifa » commands' whisper is refused. A choice of this model falls back to the recommendation.
   */
  async delete(id: string, profile: TierPrefs['profile']): Promise<boolean> {
    const m = this.model(id);
    const files = this.files(m);
    const commands = this.commandFiles(profile);
    if (files.some((e) => commands.has(e.file))) throw new SttLibraryError('commands');
    if (this.packs.get(id)?.isBusy()) throw new SttLibraryError('busy');
    const voicePack = new Set(VOICE_PACK_IDS.flatMap((v) => this.pins.filter((p) => p.id === v).map((p) => p.file)));
    const kept = new Set(
      this.catalog
        .filter((o) => o.id !== id && this.installed(o.id))
        .flatMap((o) => this.files(o).map((e) => e.file)),
    );
    let removed = false;
    for (const e of files) {
      if (kept.has(e.file) || voicePack.has(e.file)) continue;
      const path = join(this.dir, e.file);
      removed = this.present(e) || removed;
      // Only pinned file names, in the folder only Ifa writes.
      await rm(path, { force: true });
      await rm(`${path}.partial`, { force: true });
    }
    this.progress.delete(id);
    return removed;
  }

  /** Checks a choice for `use`; the caller stores it under `STT_CHOICE_KEYS[use]`. */
  validateChoice(use: SttUse, id: string, hw: HardwareInfo): void {
    const m = this.model(id);
    if (!m.uses.includes(use)) throw new SttLibraryError('wrong_use');
    if (!runtimeAvailable(m, hw.os)) throw new SttLibraryError('unavailable');
    if (!this.installed(id)) throw new SttLibraryError('not_installed');
  }

  private pack(m: SttCatalogModel): VoicePack {
    let p = this.packs.get(m.id);
    if (!p) {
      p = new VoicePack(this.dir, {
        fetch: this.deps.fetch,
        statfs: this.statfs,
        now: this.deps.now,
        catalog: this.pins,
        files: { ids: Object.values(m.files), downloadId: sttDownloadId(m.id) },
        onProgress: (progress) => {
          this.progress.set(m.id, progress);
          this.deps.onProgress?.(progress);
        },
        onReady: () => this.deps.onReady?.(m.id),
      });
      this.packs.set(m.id, p);
    }
    return p;
  }

  /** Resolves once no download runs (tests). */
  async settled(): Promise<void> {
    await Promise.all([...this.packs.values()].map((p) => p.settled()));
  }

  private async freeBytes(): Promise<number | null> {
    try {
      const s = await this.statfs(this.dir);
      return Number(BigInt(s.bavail) * BigInt(s.bsize));
    } catch {
      return null;
    }
  }
}
