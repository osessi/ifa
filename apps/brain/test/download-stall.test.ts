import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { useTempDir } from './helpers.js';

// A disk that fills up after the first write.
let writes = 0;
vi.mock('node:fs/promises', async (importOriginal) => {
  const real = await importOriginal<typeof import('node:fs/promises')>();
  return {
    ...real,
    open: async (...args: Parameters<typeof real.open>) => {
      const handle = await real.open(...args);
      return new Proxy(handle, {
        get(target, key) {
          if (key === 'write' && process.env.IFA_TEST_FULL_DISK === '1')
            return async (chunk: Uint8Array) => {
              if (writes++ > 0) throw Object.assign(new Error('no space left on device'), { code: 'ENOSPC' });
              return target.write(chunk);
            };
          const v = Reflect.get(target, key);
          return typeof v === 'function' ? v.bind(target) : v;
        },
      });
    },
  };
});

const { LocalStoreError, downloadVerified } = await import('../src/models/local/download.js');

const tmp = useTempDir();
const BODY = Buffer.from('model-bytes-'.repeat(400));
const sha = (b: Buffer) => createHash('sha256').update(b).digest('hex');

async function code(p: Promise<unknown>): Promise<string> {
  try {
    await p;
  } catch (e) {
    if (e instanceof LocalStoreError) return e.code;
    throw e;
  }
  return 'ok';
}

/** Two chunks; `hang` keeps the connection open after the first one. Aborting the request errors the body, as fetch does. */
function body(hang: boolean, signal?: AbortSignal | null) {
  return new ReadableStream<Uint8Array>({
    start(c) {
      signal?.addEventListener('abort', () => c.error(signal.reason));
      c.enqueue(new Uint8Array(BODY.subarray(0, 1000)));
      if (!hang) {
        c.enqueue(new Uint8Array(BODY.subarray(1000)));
        c.close();
      }
    },
  });
}

describe('downloadVerified, failures while streaming', () => {
  it('a_stalled_connection_ends_as_network_and_keeps_the_partial', async () => {
    const dest = join(tmp(), 'm.onnx');
    const fetch = (async (_: unknown, init?: RequestInit) => new Response(body(true, init?.signal), { status: 200 })) as typeof globalThis.fetch;
    const run = downloadVerified({ url: 'https://github.com/m/m.onnx', dest, sha256: sha(BODY), sizeBytes: BODY.length, signal: new AbortController().signal, onProgress: () => {}, fetch, stallMs: 50 });
    expect(await code(run)).toBe('network');
    expect(readFileSync(`${dest}.partial`).length).toBe(1000);
  });

  it('a_full_disk_is_disk_full_and_frees_the_partial', async () => {
    process.env.IFA_TEST_FULL_DISK = '1';
    try {
      const dest = join(tmp(), 'm.onnx');
      const fetch = (async () => new Response(body(false), { status: 200 })) as typeof globalThis.fetch;
      const run = downloadVerified({ url: 'https://github.com/m/m.onnx', dest, sha256: sha(BODY), sizeBytes: BODY.length, signal: new AbortController().signal, onProgress: () => {}, fetch });
      expect(await code(run)).toBe('disk_full');
      expect(existsSync(`${dest}.partial`)).toBe(false);
    } finally {
      delete process.env.IFA_TEST_FULL_DISK;
    }
  });

  it('the_owner_cancel_still_wins', async () => {
    const dest = join(tmp(), 'm.onnx');
    const owner = new AbortController();
    const fetch = (async (_: unknown, init?: RequestInit) => new Response(body(true, init?.signal), { status: 200 })) as typeof globalThis.fetch;
    const run = downloadVerified({ url: 'https://github.com/m/m.onnx', dest, sha256: sha(BODY), sizeBytes: BODY.length, signal: owner.signal, onProgress: () => owner.abort(new Error('cancelled')), fetch });
    await expect(run).rejects.toThrow('cancelled');
  });
});
