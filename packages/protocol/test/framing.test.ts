import { describe, expect, it } from 'vitest';
import { LineDecoder, MAX_MESSAGE_BYTES, MessageTooLargeError, encode } from '../src/index';

describe('LineDecoder', () => {
  it('decoder_splits_lines', () => {
    const d = new LineDecoder();
    expect(d.push('{"a":1}\n{"b"')).toEqual(['{"a":1}']);
    expect(d.push(':2}\n')).toEqual(['{"b":2}']);
  });

  it('decoder_rejects_oversized', () => {
    const d = new LineDecoder();
    const big = 'x'.repeat(MAX_MESSAGE_BYTES + 1);
    expect(() => d.push(big + '\n')).toThrow(MessageTooLargeError);
    expect(d.push('{"ok":1}\n')).toEqual(['{"ok":1}']);
  });

  it('rejects oversized line arriving in chunks and resyncs', () => {
    const d = new LineDecoder();
    expect(() => {
      d.push('x'.repeat(MAX_MESSAGE_BYTES));
      d.push('yy');
    }).toThrow(MessageTooLargeError);
    expect(d.push('zzz\n{"ok":1}\n')).toEqual(['{"ok":1}']);
  });

  it('counts UTF-8 bytes, not characters', () => {
    const d = new LineDecoder();
    const line = 'é'.repeat(MAX_MESSAGE_BYTES / 2 + 1);
    expect(() => d.push(line + '\n')).toThrow(MessageTooLargeError);
  });

  it('accepts a line of exactly the limit', () => {
    const d = new LineDecoder();
    const line = 'x'.repeat(MAX_MESSAGE_BYTES);
    expect(d.push(line + '\n')).toEqual([line]);
  });
});

describe('encode', () => {
  it('appends a newline', () => {
    expect(encode({ a: 1 })).toBe('{"a":1}\n');
  });
});

describe('UTF-8 length', () => {
  it('counts astral characters as 4 bytes', () => {
    const d = new LineDecoder();
    const line = '😀'.repeat(MAX_MESSAGE_BYTES / 4);
    expect(d.push(line + '\n')).toEqual([line]);
    expect(() => d.push(line + 'x\n')).toThrow(MessageTooLargeError);
  });
});
