import { createHash } from 'node:crypto';
import { existsSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { download } from '../../../scripts/fetch-models.mjs';
import { useTempDir } from './helpers.js';

const tmp = useTempDir();
const sha = (b: Uint8Array) => createHash('sha256').update(b).digest('hex');

/** Fake `fetch` streaming `chunks`, counting how many were pulled. */
function streaming(chunks: Uint8Array[]) {
  const state = { pulled: 0 };
  const fetchImpl = (async () => {
    const body = new ReadableStream<Uint8Array>({
      pull(c) {
        const next = chunks[state.pulled++];
        if (next) c.enqueue(next);
        else c.close();
      },
    });
    return new Response(body, { status: 200 });
  }) as unknown as typeof fetch;
  return { fetchImpl, state };
}

describe('fetch-models download', () => {
  it('download_stops_once_more_bytes_than_expected_arrive', async () => {
    const chunk = new Uint8Array(1024).fill(7);
    const { fetchImpl, state } = streaming(Array.from({ length: 100 }, () => chunk));
    const dest = join(tmp(), 'model.gguf');
    await expect(download('https://example.test/m', dest, 'x', { sizeBytes: 2048, fetchImpl })).rejects.toThrow(/taille dépassée/);
    // Stopped early, not after the whole body; no file left behind.
    expect(state.pulled).toBeLessThan(10);
    expect(existsSync(dest)).toBe(false);
    expect(readdirSync(tmp())).toEqual([]);
  });

  it('download_within_expected_size_succeeds', async () => {
    const data = new Uint8Array(2048).fill(3);
    const { fetchImpl } = streaming([data.subarray(0, 1024), data.subarray(1024)]);
    const dest = join(tmp(), 'model.gguf');
    await download('https://example.test/m', dest, sha(data), { sizeBytes: 2048, fetchImpl });
    expect(existsSync(dest)).toBe(true);
  });

  it('timeout_message_shows_the_limit_used', async () => {
    const fetchImpl = ((_url: unknown, init: { signal: AbortSignal }) =>
      new Promise((_, reject) => init.signal.addEventListener('abort', () => reject(init.signal.reason)))) as unknown as typeof fetch;
    await expect(download('https://example.test/m', join(tmp(), 'f'), 'x', { fetchImpl, timeoutMs: 20 })).rejects.toThrow(
      'délai dépassé (20 ms)',
    );
  });
});
