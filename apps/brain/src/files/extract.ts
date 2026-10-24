import { open, readFile } from 'node:fs/promises';
import { extname } from 'node:path';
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

async function headBytes(path: string, max: number): Promise<Buffer> {
  const fh = await open(path, 'r');
  try {
    const buf = Buffer.alloc(max);
    const { bytesRead } = await fh.read(buf, 0, max, 0);
    return buf.subarray(0, bytesRead);
  } finally {
    await fh.close();
  }
}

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

/**
 * The file's text, read on this machine only: plain text as is (UTF-8, bounded), PDF from its text layer, DOCX through
 * mammoth; a PNG or JPEG small enough for a vision model as its bytes. Throws on a read error (missing, no access).
 */
export async function extractText(path: string, kind: FileKind, size: number): Promise<Extracted> {
  switch (kind) {
    case 'text': {
      const raw = (await headBytes(path, MAX_TEXT_BYTES)).toString('utf8');
      const text = path.toLowerCase().endsWith('.rtf') ? rtfText(raw) : raw;
      return { text: cut(text) };
    }
    case 'pdf': {
      if (size > MAX_PARSED_BYTES) return { none: true };
      const { text, pages } = await pdfText(new Uint8Array(await readFile(path)));
      return text.trim() ? { text: cut(text), pages } : { none: true };
    }
    case 'docx': {
      if (size > MAX_PARSED_BYTES) return { none: true };
      const mammoth = await import('mammoth');
      const { value } = await mammoth.extractRawText({ buffer: await readFile(path) });
      return value.trim() ? { text: cut(value) } : { none: true };
    }
    case 'image': {
      // shortcut: larger photos are not downscaled, kept by reference only; add a resize when one is needed.
      if (size > MAX_IMAGE_BYTES) return { none: true };
      return { image: await readFile(path), mime: kindOf(path).mime as 'image/png' | 'image/jpeg' };
    }
    default:
      return { none: true };
  }
}
