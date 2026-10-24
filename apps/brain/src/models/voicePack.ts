import { createHash } from 'node:crypto';
import { createReadStream, statSync } from 'node:fs';
import { mkdir, rm, statfs } from 'node:fs/promises';
import { join } from 'node:path';
import { ASR_PACK_DOWNLOAD_ID, VOICE_PACK_DOWNLOAD_ID, type LocalDownloadProgress, type VoicePackDownloadResult, type VoicePackStatus } from '@ifa/protocol';
import modelsJson from '../../../../scripts/models.json' with { type: 'json' };
import { log } from '../log.js';
import { LocalStoreError, downloadVerified } from './local/download.js';
import type { TierPrefs } from './local/tiers.js';

/**
 * Voice pack: the voice chain's models (VAD, wake features, voiceprint, whisper), pinned in
 * `scripts/models.json` and downloaded into the core's voice models folder only when the user
 * asks. The core re-verifies each file against the same pins before loading it.
 *
 * The optional « Dictée et réunions » pack (`pack: 'asr'`, about 700 MB) holds Parakeet v3 and the
 * diarizer's models, downloaded only on the owner's click; whisper keeps the « Ifa » commands.
 */

export const VOICE_PACK_IDS = ['silero_vad', 'openwakeword_melspectrogram', 'openwakeword_embedding', 'wespeaker_resnet34'] as const;
/** Parakeet v3 and the diarizer (pyannote + the voiceprint's WeSpeaker). */
export const ASR_PACK_IDS = [
  'parakeet_v3_encoder',
  'parakeet_v3_decoder',
  'parakeet_v3_joiner',
  'parakeet_v3_tokens',
  'pyannote_segmentation_3_0',
  'wespeaker_resnet34',
] as const;

export interface VoicePackEntry {
  id: string;
  url: string;
  file: string;
  sha256: string;
  sizeBytes: number;
}

const CATALOG: VoicePackEntry[] = (modelsJson as Array<Partial<VoicePackEntry> & { id: string }>)
  .filter((e): e is VoicePackEntry => typeof e.url === 'string' && typeof e.sizeBytes === 'number' && typeof e.file === 'string')
  .map(({ id, url, file, sha256, sizeBytes }) => ({ id, url, file, sha256, sizeBytes }));

const whisperFor = (profile: TierPrefs['profile']) => (profile === 'ultralight' ? 'whisper_base' : 'whisper_small_q5_1');

/** Pack files for a resource profile, from `catalog` (default: `scripts/models.json`, checked complete by the tests). */
export function voicePackEntries(profile: TierPrefs['profile'], catalog: readonly VoicePackEntry[] = CATALOG): VoicePackEntry[] {
  return [...VOICE_PACK_IDS, whisperFor(profile)].flatMap((id) => catalog.filter((c) => c.id === id));
}

/** Free space kept on top of the pack. */
const DISK_MARGIN_BYTES = 1024 ** 3;
const PROGRESS_INTERVAL_MS = 250;

export interface VoicePackDeps {
  /** Which pack this instance serves (default: the voice pack). */
  pack?: 'voice' | 'asr';
  /** These pinned files instead of a pack's (a transcription library model), progress under `downloadId`. */
  files?: { ids: readonly string[]; downloadId: string };
  fetch?: typeof fetch;
  statfs?: (dir: string) => Promise<{ bavail: number | bigint; bsize: number | bigint }>;
  /** Pinned entries (tests: in-memory files). */
  catalog?: readonly VoicePackEntry[];
  onProgress?: (p: LocalDownloadProgress) => void;
  /** Every file of the pack is downloaded and verified. */
  onReady?: () => void;
  now?: () => number;
}

export class VoicePack {
  private readonly fetch: typeof fetch | undefined;
  private readonly statfs: NonNullable<VoicePackDeps['statfs']>;
  private readonly catalog: readonly VoicePackEntry[];
  private readonly onProgress: (p: LocalDownloadProgress) => void;
  private readonly onReady: () => void;
  private readonly now: () => number;
  private readonly pack: 'voice' | 'asr';
  private readonly files: VoicePackDeps['files'];
  /** Files already hashed, by name: `size:mtime` when they matched their pin. */
  private readonly verifiedFiles = new Map<string, string>();
  private active: { controller: AbortController; done: Promise<void> } | null = null;
  private starting = false;

  constructor(
    readonly dir: string,
    deps: VoicePackDeps = {},
  ) {
    this.fetch = deps.fetch;
    this.statfs = deps.statfs ?? ((d) => statfs(d, { bigint: true }));
    this.catalog = deps.catalog ?? CATALOG;
    this.onProgress = deps.onProgress ?? (() => {});
    this.onReady = deps.onReady ?? (() => {});
    this.now = deps.now ?? Date.now;
    this.pack = deps.pack ?? 'voice';
    this.files = deps.files;
  }

  /** This pack's files (`profile` picks the voice pack's whisper; the ASR pack has none). */
  private entries(profile: TierPrefs['profile']): VoicePackEntry[] {
    if (this.files) return this.files.ids.flatMap((id) => this.catalog.filter((c) => c.id === id));
    if (this.pack === 'voice') return voicePackEntries(profile, this.catalog);
    return ASR_PACK_IDS.flatMap((id) => this.catalog.filter((c) => c.id === id));
  }

  async status(profile: TierPrefs['profile']): Promise<VoicePackStatus> {
    const files = [];
    for (const e of this.entries(profile)) {
      const present = statSync(join(this.dir, e.file), { throwIfNoEntry: false })?.isFile() ?? false;
      files.push({ id: e.id, sizeBytes: e.sizeBytes, present, verified: present && (await this.verify(e)) });
    }
    return {
      files,
      missingBytes: files.reduce((sum, f) => sum + (f.verified ? 0 : f.sizeBytes), 0),
      freeBytes: await this.freeBytes(),
      downloading: this.active !== null,
    };
  }

  /** Starts the download of the missing files and returns; progress comes by `onProgress`. */
  async download(profile: TierPrefs['profile']): Promise<VoicePackDownloadResult> {
    if (this.active || this.starting) return { error: 'busy' };
    this.starting = true;
    try {
      const status = await this.status(profile);
      if (status.freeBytes !== null && status.missingBytes > status.freeBytes - DISK_MARGIN_BYTES) return { error: 'disk_full' };
      const todo = this.entries(profile).filter((e) => !status.files.find((f) => f.id === e.id)!.verified);
      const controller = new AbortController();
      const keep = new Set(this.entries(profile).map((e) => e.file));
      this.active = { controller, done: this.run(todo, status.missingBytes, keep, controller.signal) };
      return { started: true };
    } finally {
      this.starting = false;
    }
  }

  /** Stops the download; partial files are kept for a resume. */
  cancel(): boolean {
    if (!this.active) return false;
    this.active.controller.abort(new LocalStoreError('network', 'annulé'));
    return true;
  }

  /** A download is starting or running. */
  isBusy(): boolean {
    return this.active !== null || this.starting;
  }

  /** Resolves once no download is running (tests). */
  async settled(): Promise<void> {
    await this.active?.done;
  }

  private async run(todo: VoicePackEntry[], total: number, keep: ReadonlySet<string>, signal: AbortSignal): Promise<void> {
    let done = 0;
    let lastEmit = 0;
    const id = this.files?.downloadId ?? (this.pack === 'asr' ? ASR_PACK_DOWNLOAD_ID : VOICE_PACK_DOWNLOAD_ID);
    const emit = (p: Omit<LocalDownloadProgress, 'id'>) => this.onProgress({ id, ...p });
    try {
      await mkdir(this.dir, { recursive: true });
      emit({ state: 'downloading', receivedBytes: 0, totalBytes: total });
      for (const e of todo) {
        const dest = join(this.dir, e.file);
        // A file that failed its pin is never loaded by the core: replaced.
        await rm(dest, { force: true });
        this.verifiedFiles.delete(e.file);
        await downloadVerified({
          url: e.url,
          dest,
          sha256: e.sha256,
          sizeBytes: e.sizeBytes,
          signal,
          fetch: this.fetch,
          onProgress: ({ received }) => {
            const now = this.now();
            if (now - lastEmit < PROGRESS_INTERVAL_MS) return;
            lastEmit = now;
            emit({ state: 'downloading', receivedBytes: Math.min(total, done + received), totalBytes: total });
          },
        });
        this.remember(e);
        done += e.sizeBytes;
      }
      if (this.pack === 'voice' && !this.files) await this.dropOtherWhispers(keep);
      emit({ state: 'done', receivedBytes: total, totalBytes: total });
      this.onReady();
    } catch (e) {
      if (signal.aborted) {
        emit({ state: 'cancelled', receivedBytes: done, totalBytes: total });
      } else {
        const code = e instanceof LocalStoreError ? e.code : 'io';
        if (!(e instanceof LocalStoreError)) log.warn(`voice pack download failed (${e instanceof Error ? e.name : 'error'})`);
        emit({ state: 'error', receivedBytes: done, totalBytes: total, error: code });
      }
    } finally {
      this.active = null;
    }
  }

  /**
   * Once the pack for a profile is complete, the other profile's whisper (150–190 MB) and its partial go. Only
   * pinned file names in this folder, which only Ifa writes.
   */
  private async dropOtherWhispers(keep: ReadonlySet<string>): Promise<void> {
    for (const e of this.catalog.filter((c) => c.id.startsWith('whisper_') && !keep.has(c.file))) {
      const path = join(this.dir, e.file);
      await rm(path, { force: true });
      await rm(`${path}.partial`, { force: true });
      this.verifiedFiles.delete(e.file);
    }
  }

  private stamp(file: string): string | null {
    const s = statSync(join(this.dir, file), { throwIfNoEntry: false });
    return s?.isFile() ? `${s.size}:${s.mtimeMs}` : null;
  }

  private remember(e: VoicePackEntry): void {
    const stamp = this.stamp(e.file);
    if (stamp) this.verifiedFiles.set(e.file, stamp);
  }

  /** Size first (cheap), then the SHA-256, cached while the file is unchanged. */
  private async verify(e: VoicePackEntry): Promise<boolean> {
    const stamp = this.stamp(e.file);
    if (!stamp || !stamp.startsWith(`${e.sizeBytes}:`)) return false;
    if (this.verifiedFiles.get(e.file) === stamp) return true;
    const hash = createHash('sha256');
    for await (const chunk of createReadStream(join(this.dir, e.file))) hash.update(chunk as Buffer);
    if (hash.digest('hex') !== e.sha256) return false;
    this.verifiedFiles.set(e.file, stamp);
    return true;
  }

  private async freeBytes(): Promise<number | null> {
    try {
      await mkdir(this.dir, { recursive: true });
      const s = await this.statfs(this.dir);
      return Number(BigInt(s.bavail) * BigInt(s.bsize));
    } catch {
      return null;
    }
  }
}
