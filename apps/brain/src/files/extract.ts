import { createHash } from 'node:crypto';
import { constants } from 'node:fs';
import { lstat, open } from 'node:fs/promises';
import { extname } from 'node:path';
import { Worker } from 'node:worker_threads';
import { crc32, inflateRawSync } from 'node:zlib';
import { MAX_IMAGE_BYTES } from '../models/types.js';

/** Longest text kept from one file (the memory store keeps the first 16 000 characters of it). */
export const MAX_TEXT_CHARS = 100_000;
/** Bytes read from a plain-text file: enough for `MAX_TEXT_CHARS` characters of UTF-8. */
const MAX_TEXT_BYTES = 4 * MAX_TEXT_CHARS;
/** PDF and DOCX files are parsed whole: larger ones are kept by reference only. */
export const MAX_PARSED_BYTES = 50 * 1024 * 1024;
const MAX_PDF_PAGES = 300;

export type FileKind = 'text' | 'pdf' | 'docx' | 'image' | 'other';

const KINDS: Record<string, { kind: FileKind; mime: string }> = {
  '.txt': { kind: 'text', mime: 'text/plain' },
  '.md': { kind: 'text', mime: 'text/markdown' },
  '.csv': { kind: 'text', mime: 'text/csv' },
  '.json': { kind: 'text', mime: 'application/json' },
  '.rtf': { kind: 'text', mime: 'application/rtf' },
  '.pdf': { kind: 'pdf', mime: 'application/pdf' },
  '.docx': { kind: 'docx', mime: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document' },
  '.png': { kind: 'image', mime: 'image/png' },
  '.jpg': { kind: 'image', mime: 'image/jpeg' },
  '.jpeg': { kind: 'image', mime: 'image/jpeg' },
};

/** Kind and MIME type from the extension (the content is never trusted to say what it is). */
export function kindOf(path: string): { kind: FileKind; mime: string } {
  return KINDS[extname(path).toLowerCase()] ?? { kind: 'other', mime: 'application/octet-stream' };
}

export type Extracted =
  | { text: string; pages?: number }
  | { image: Buffer; mime: 'image/png' | 'image/jpeg' }
  /** Nothing readable here (unknown type, too large, no text layer): kept by reference only. */
  | { none: true };

const cut = (text: string) => (text.length > MAX_TEXT_CHARS ? text.slice(0, MAX_TEXT_CHARS) : text);

/** RTF control words and groups removed: what is left is the text. */
const rtfText = (rtf: string) =>
  rtf
    .replace(/\\par[d]?\b/g, '\n')
    .replace(/\{\\\*[^{}]*\}/g, '')
    .replace(/\\'[0-9a-f]{2}/gi, '')
    .replace(/\\[a-z]+-?\d* ?/gi, '')
    .replace(/[{}]/g, '');

async function pdfText(data: Uint8Array): Promise<{ text: string; pages: number }> {
  const pdfjs = await import('pdfjs-dist/legacy/build/pdf.mjs');
  // The worker runs in this thread (no worker file to find once bundled).
  // @ts-expect-error -- the worker entry ships without types; only its presence matters.
  (globalThis as { pdfjsWorker?: unknown }).pdfjsWorker ??= await import('pdfjs-dist/legacy/build/pdf.worker.mjs');
  // A hostile PDF never gets fonts loaded or anything fetched (pdf.js 5+ never evaluates font code).
  const task = pdfjs.getDocument({ data, disableFontFace: true, useSystemFonts: false, stopAtErrors: false, verbosity: 0 });
  try {
    const doc = await task.promise;
    const parts: string[] = [];
    let length = 0;
    for (let n = 1; n <= Math.min(doc.numPages, MAX_PDF_PAGES) && length < MAX_TEXT_CHARS; n++) {
      const content = await (await doc.getPage(n)).getTextContent();
      const line = content.items.map((i) => ('str' in i ? i.str : '')).join(' ');
      parts.push(line);
      length += line.length;
    }
    return { text: parts.join('\n'), pages: doc.numPages };
  } finally {
    await task.destroy();
  }
}

/** A DOCX is a zip: refused before inflating when it declares more than this, in total or in entries. */
export const MAX_DOCX_UNCOMPRESSED = 100 * 1024 * 1024;
export const MAX_DOCX_ENTRIES = 2_000;

interface ZipEntry {
  name: string;
  method: number;
  flags: number;
  crc: number;
  compressed: number;
  inflated: number;
  local: number;
}

/**
 * The zip's central directory: well formed, at most `MAX_DOCX_ENTRIES` entries, at most `MAX_DOCX_UNCOMPRESSED` bytes
 * declared once inflated, no ZIP64. `null` otherwise. Declared sizes are only claims: `safeUnzip` checks them.
 */
function zipDirectory(data: Buffer): ZipEntry[] | null {
  const EOCD = 0x06054b50;
  const CEN = 0x02014b50;
  let end = -1;
  for (let i = data.length - 22; i >= Math.max(0, data.length - 22 - 0xffff); i--) {
    if (data.readUInt32LE(i) === EOCD) {
      end = i;
      break;
    }
  }
  if (end < 0) return null;
  const count = data.readUInt16LE(end + 10);
  const size = data.readUInt32LE(end + 12);
  const offset = data.readUInt32LE(end + 16);
  if (count === 0xffff || count > MAX_DOCX_ENTRIES || offset + size > end) return null;
  const entries: ZipEntry[] = [];
  let at = offset;
  let total = 0;
  for (let n = 0; n < count; n++) {
    if (at + 46 > end || data.readUInt32LE(at) !== CEN) return null;
    const inflated = data.readUInt32LE(at + 24);
    const compressed = data.readUInt32LE(at + 20);
    if (inflated === 0xffffffff || compressed === 0xffffffff) return null;
    total += inflated;
    if (total > MAX_DOCX_UNCOMPRESSED) return null;
    const nameLength = data.readUInt16LE(at + 28);
    if (at + 46 + nameLength > end) return null;
    entries.push({
      name: data.toString('utf8', at + 46, at + 46 + nameLength),
      flags: data.readUInt16LE(at + 8),
      method: data.readUInt16LE(at + 10),
      crc: data.readUInt32LE(at + 16),
      compressed,
      inflated,
      local: data.readUInt32LE(at + 42),
    });
    at += 46 + nameLength + data.readUInt16LE(at + 30) + data.readUInt16LE(at + 32);
  }
  return entries;
}

/** True if the zip's directory passes `zipDirectory`'s bounds. */
export const checkZip = (data: Buffer): boolean => zipDirectory(data) !== null;

/**
 * Every entry inflated here, never trusting a declared size: each one stops at its declared size and at the running
 * total (`MAX_DOCX_UNCOMPRESSED`) and must come out exactly that long with its CRC. Local headers must agree with the
 * directory (method, sizes unless a data descriptor follows, CRC). `null` on any doubt.
 */
export function safeUnzip(data: Buffer): Map<string, Buffer> | null {
  const entries = zipDirectory(data);
  if (!entries) return null;
  const parts = new Map<string, Buffer>();
  let budget = MAX_DOCX_UNCOMPRESSED;
  for (const e of entries) {
    const at = e.local;
    if (at + 30 > data.length || data.readUInt32LE(at) !== 0x04034b50) return null;
    const flags = data.readUInt16LE(at + 6);
    const method = data.readUInt16LE(at + 8);
    if (method !== e.method || (flags & 1) !== 0) return null;
    // Bit 3: sizes and CRC follow the data; the local header holds zeros (or the same values).
    const described = (flags & 8) !== 0;
    const [crc, compressed, inflated] = [data.readUInt32LE(at + 14), data.readUInt32LE(at + 18), data.readUInt32LE(at + 22)];
    if (!(described && crc === 0 && compressed === 0 && inflated === 0) && (crc !== e.crc || compressed !== e.compressed || inflated !== e.inflated)) {
      return null;
    }
    const start = at + 30 + data.readUInt16LE(at + 26) + data.readUInt16LE(at + 28);
    if (start + e.compressed > data.length || e.inflated > budget) return null;
    const body = data.subarray(start, start + e.compressed);
    let out: Buffer;
    if (e.method === 0) out = body;
    else if (e.method === 8) {
      try {
        // One byte more than declared: an entry that inflates past its claim is caught, never inflated further.
        out = inflateRawSync(body, { maxOutputLength: e.inflated + 1 });
      } catch {
        return null;
      }
    } else return null;
    if (out.length !== e.inflated || crc32(out) !== e.crc) return null;
    budget -= out.length;
    if (!e.name.endsWith('/')) parts.set(e.name, out);
  }
  return parts;
}

/** A zip of `parts`, stored (no compression): what mammoth reads after `safeUnzip`, so it inflates nothing itself. */
function storedZip(parts: Map<string, Buffer>): Buffer {
  const chunks: Buffer[] = [];
  const central: Buffer[] = [];
  let offset = 0;
  for (const [n, body] of parts) {
    const name = Buffer.from(n);
    const crc = crc32(body);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(body.length, 18);
    local.writeUInt32LE(body.length, 22);
    local.writeUInt16LE(name.length, 26);
    const cen = Buffer.alloc(46);
    cen.writeUInt32LE(0x02014b50, 0);
    cen.writeUInt16LE(20, 4);
    cen.writeUInt16LE(20, 6);
    cen.writeUInt32LE(crc, 16);
    cen.writeUInt32LE(body.length, 20);
    cen.writeUInt32LE(body.length, 24);
    cen.writeUInt16LE(name.length, 28);
    cen.writeUInt32LE(offset, 42);
    chunks.push(local, name, body);
    central.push(cen, name);
    offset += 30 + name.length + body.length;
  }
  const dir = Buffer.concat(central);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(parts.size, 8);
  end.writeUInt16LE(parts.size, 10);
  end.writeUInt32LE(dir.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...chunks, dir, end]);
}

/**
 * The file's text from its bytes (as `readDropped` kept them), on this machine only: plain text as is (UTF-8, bounded),
 * PDF from its text layer, DOCX through mammoth; a PNG or JPEG as its bytes. `data` null: kept by reference only.
 * Runs in the calling thread: PDF and DOCX go through `extractBounded` instead.
 */
export async function extractText(data: Buffer | null, kind: FileKind, name: string): Promise<Extracted> {
  if (!data) return { none: true };
  switch (kind) {
    case 'text': {
      const raw = data.subarray(0, MAX_TEXT_BYTES).toString('utf8');
      return { text: cut(name.toLowerCase().endsWith('.rtf') ? rtfText(raw) : raw) };
    }
    case 'pdf': {
      const { text, pages } = await pdfText(new Uint8Array(data));
      return text.trim() ? { text: cut(text), pages } : { none: true };
    }
    case 'docx': {
      // Inflated and checked here; mammoth only reads the stored copy.
      const parts = safeUnzip(data);
      if (!parts) return { none: true };
      const mammoth = await import('mammoth');
      const { value } = await mammoth.extractRawText({ buffer: storedZip(parts) });
      return value.trim() ? { text: cut(value) } : { none: true };
    }
    case 'image':
      return { image: data, mime: kindOf(name).mime as 'image/png' | 'image/jpeg' };
    default:
      return { none: true };
  }
}

/** Bytes of a dropped file worth extracting, by kind: larger ones are kept by reference only. */
function keptBytes(kind: FileKind, size: number): number {
  if (kind === 'text') return Math.min(size, MAX_TEXT_BYTES);
  if (kind === 'pdf' || kind === 'docx') return size <= MAX_PARSED_BYTES ? size : 0;
  // shortcut: larger photos are not downscaled, kept by reference only; add a resize when one is needed.
  if (kind === 'image') return size <= MAX_IMAGE_BYTES ? size : 0;
  return 0;
}

/**
 * Opens a dropped path once, never through a link (`lstat`, then `O_NOFOLLOW` where the system has it), and from that
 * one descriptor hashes the whole file and keeps the bytes worth extracting. Throws when it is no regular file.
 */
export async function readDropped(path: string, kind: FileKind): Promise<{ size: number; sha256: string; data: Buffer | null }> {
  if (!(await lstat(path)).isFile()) throw new Error('not a regular file');
  const fh = await open(path, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
  try {
    const st = await fh.stat();
    if (!st.isFile()) throw new Error('not a regular file');
    const keep = keptBytes(kind, st.size);
    const kept = Buffer.alloc(keep);
    const hash = createHash('sha256');
    const chunk = Buffer.alloc(1024 * 1024);
    for (let pos = 0; ; ) {
      const { bytesRead } = await fh.read(chunk, 0, chunk.length, pos);
      if (bytesRead === 0) break;
      hash.update(chunk.subarray(0, bytesRead));
      if (pos < keep) chunk.copy(kept, pos, 0, Math.min(bytesRead, keep - pos));
      pos += bytesRead;
    }
    return { size: st.size, sha256: hash.digest('hex'), data: keep > 0 ? kept : null };
  } finally {
    await fh.close();
  }
}

export class ExtractError extends Error {
  constructor(readonly code: 'timeout' | 'failed') {
    super(`extraction ${code}`);
    this.name = 'ExtractError';
  }
}

export const EXTRACT_TIMEOUT_MS = 30_000;
const EXTRACT_HEAP_MB = 512;

declare const __IFA_BUNDLED__: boolean | undefined;
/** The worker entry: bundled next to the brain, or the TypeScript source through tsx in development and tests. */
const defaultWorker = () =>
  typeof __IFA_BUNDLED__ !== 'undefined' && __IFA_BUNDLED__ ? new URL('./extract-worker.mjs', import.meta.url) : new URL('./extractWorker.ts', import.meta.url);

/**
 * `extractText` with PDF and DOCX parsed in a worker thread: bounded heap, killed after `timeoutMs`, so a stalled or
 * inflating file never blocks or crashes the brain. Throws `ExtractError` (`timeout`, `failed`).
 */
export async function extractBounded(
  data: Buffer | null,
  kind: FileKind,
  name: string,
  opts: { timeoutMs?: number; maxOldGenerationSizeMb?: number; workerUrl?: URL } = {},
): Promise<Extracted> {
  if (!data || (kind !== 'pdf' && kind !== 'docx' && !opts.workerUrl)) return extractText(data, kind, name);
  const url = opts.workerUrl ?? defaultWorker();
  const worker = new Worker(url, {
    workerData: { data, kind, name },
    resourceLimits: { maxOldGenerationSizeMb: opts.maxOldGenerationSizeMb ?? EXTRACT_HEAP_MB, maxYoungGenerationSizeMb: 64 },
    ...(url.pathname.endsWith('.ts') ? { execArgv: ['--import', 'tsx'] } : {}),
    stdout: true,
  });
  try {
    return await new Promise<Extracted>((resolve, reject) => {
      const timer = setTimeout(() => reject(new ExtractError('timeout')), opts.timeoutMs ?? EXTRACT_TIMEOUT_MS);
      worker.once('message', (m: { ok: true; result: Extracted } | { ok: false }) => {
        clearTimeout(timer);
        if (!m.ok) return reject(new ExtractError('failed'));
        const r = m.result;
        resolve('image' in r ? { ...r, image: Buffer.from(r.image) } : r);
      });
      worker.once('error', () => {
        clearTimeout(timer);
        reject(new ExtractError('failed'));
      });
      worker.once('exit', () => {
        clearTimeout(timer);
        reject(new ExtractError('failed'));
      });
    });
  } finally {
    await worker.terminate();
  }
}
