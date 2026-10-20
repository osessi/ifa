/** Maximum size of one message line, in UTF-8 bytes, newline excluded. */
export const MAX_MESSAGE_BYTES = 1_048_576;

export class MessageTooLargeError extends Error {
  /** Valid lines decoded from the same chunk, which would otherwise be lost. */
  readonly lines: string[];

  constructor(lines: string[] = []) {
    super(`message exceeds ${MAX_MESSAGE_BYTES} bytes`);
    this.name = 'MessageTooLargeError';
    this.lines = lines;
  }
}

/** UTF-8 byte length (no Buffer/TextEncoder: the package must also load in the UI). */
function byteLength(s: string): number {
  let bytes = 0;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    if (c < 0x80) bytes += 1;
    else if (c < 0x800) bytes += 2;
    else if (c >= 0xd800 && c <= 0xdbff && i + 1 < s.length) {
      bytes += 4; // surrogate pair
      i++;
    } else bytes += 3;
  }
  return bytes;
}

/**
 * Splits an NDJSON stream into lines. An oversized line raises
 * MessageTooLargeError (once) and is discarded up to its terminating newline,
 * after which decoding resumes normally. Blank lines are skipped.
 */
export class LineDecoder {
  private buffer = '';
  private discarding = false;

  push(chunk: string): string[] {
    const lines: string[] = [];
    let oversized = false;
    const parts = chunk.split('\n');
    const last = parts.length - 1;

    parts.forEach((part, i) => {
      if (this.discarding) {
        if (i < last) this.discarding = false; // newline ends the bad line
        return;
      }
      const text = this.buffer + part;
      if (byteLength(text) > MAX_MESSAGE_BYTES) {
        oversized = true;
        this.buffer = '';
        this.discarding = i === last; // still inside the line if no newline yet
        return;
      }
      if (i < last) {
        this.buffer = '';
        if (text.length > 0) lines.push(text);
      } else {
        this.buffer = text;
      }
    });

    if (oversized) throw new MessageTooLargeError(lines);
    return lines;
  }
}

export function encode(msg: object): string {
  return JSON.stringify(msg) + '\n';
}
