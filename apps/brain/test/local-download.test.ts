import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import type { HardwareInfo, LocalDownloadProgress } from '@ifa/protocol';
import { LocalModelStore, LocalStoreError, isAllowedHfHost, parseHfRef } from '../src/models/local/download.js';
import type { LocalModelEntry } from '../src/models/local/tiers.js';
import { useTempDir } from './helpers.js';

const tmp = useTempDir();

const BYTES = Buffer.from('GGUF' + 'x'.repeat(5_000));
const SHA = createHash('sha256').update(BYTES).digest('hex');
const REV = 'a'.repeat(40);

const entry: LocalModelEntry = {
  id: 'tiny-q4km',
  label: 'Tiny',
  repo: 'acme/Tiny-GGUF',
  revision: REV,
  file: 'Tiny-Q4_K_M.gguf',
  sha256: SHA,
  sizeBytes: BYTES.length,
  license: 'Apache-2.0',
  quant: 'Q4_K_M',
  minRamGb: 1,
};

const hw: HardwareInfo = {
  os: 'macos',
  arch: 'x86_64',
  appleSilicon: false,
  ramGb: 16,
  physicalCores: 4,
  gpu: 'none',
  vramGb: null,
  onBattery: false,
  cpuBrand: 'Intel',
};

interface Seen {
  url: string;
  init: RequestInit;
}

/**
 * Faux Hugging Face : `resolve` → 302 vers le CDN (ou vers `redirectTo`), le CDN sert `body`
 * (plages prises en charge si `ranges`). L'API de dépôt rend `api`.
 */
function fakeHf(opts: { body?: Buffer; ranges?: boolean; redirectTo?: string; api?: unknown; apiStatus?: number; slow?: Promise<void> } = {}) {
  const seen: Seen[] = [];
  const body = opts.body ?? BYTES;
  const fetch = (async (input: string | URL | Request, init: RequestInit = {}) => {
    const url = String(input);
    seen.push({ url, init });
    const u = new URL(url);
    if (u.host === 'huggingface.co' && u.pathname.startsWith('/api/models/')) {
      return new Response(JSON.stringify(opts.api ?? {}), { status: opts.apiStatus ?? 200, headers: { 'content-type': 'application/json' } });
    }
    if (u.host === 'huggingface.co' && u.pathname.includes('/resolve/')) {
      return new Response(null, { status: 302, headers: { location: opts.redirectTo ?? `https://cas-bridge.xethub.hf.co/xet/${u.pathname.split('/').pop()}?sig=1` } });
    }
    if (u.host.endsWith('.hf.co')) {
      const range = new Headers(init.headers).get('range');
      let start = 0;
      if (range && opts.ranges !== false) start = Number(/^bytes=(\d+)-$/.exec(range)![1]);
      const slice = body.subarray(start);
      const stream = new ReadableStream<Uint8Array>({
        async start(controller) {
          const half = Math.floor(slice.length / 2);
          controller.enqueue(new Uint8Array(slice.subarray(0, half)));
          if (opts.slow) await opts.slow;
          controller.enqueue(new Uint8Array(slice.subarray(half)));
          controller.close();
        },
      });
      const headers: Record<string, string> = { 'content-length': String(slice.length) };
      if (start > 0) headers['content-range'] = `bytes ${start}-${body.length - 1}/${body.length}`;
      if (init.signal) init.signal.addEventListener('abort', () => stream.cancel().catch(() => {}));
      return new Response(stream, { status: start > 0 ? 206 : 200, headers });
    }
    return new Response('nope', { status: 404 });
  }) as typeof globalThis.fetch;
  return { fetch, seen };
}

const bigDisk = async () => ({ bavail: 10n ** 12n, bsize: 1n });

function store(fetch: typeof globalThis.fetch, over: Partial<ConstructorParameters<typeof LocalModelStore>[1]> = {}) {
  const dir = tmp();
  const events: LocalDownloadProgress[] = [];
  const s = new LocalModelStore(dir, { fetch, statfs: bigDisk, catalog: [entry], onProgress: (p) => events.push(p), ...over });
  return { s, dir, llm: join(dir, 'llm'), events };
}

describe('références Hugging Face', () => {
  it('parses_hf_refs', () => {
    expect(parseHfRef({ repo: 'unsloth/Qwen3-0.6B-GGUF', file: 'Qwen3-0.6B-Q8_0.gguf' })).toEqual({
      repo: 'unsloth/Qwen3-0.6B-GGUF',
      file: 'Qwen3-0.6B-Q8_0.gguf',
      revision: 'main',
    });
    expect(parseHfRef({ url: 'https://huggingface.co/unsloth/Qwen3-0.6B-GGUF/resolve/main/sub/Model-Q4_K_M.gguf?download=true' })).toEqual({
      repo: 'unsloth/Qwen3-0.6B-GGUF',
      file: 'sub/Model-Q4_K_M.gguf',
      revision: 'main',
    });
    expect(parseHfRef({ url: `https://huggingface.co/acme/x/blob/${REV}/m.GGUF` })).toEqual({ repo: 'acme/x', file: 'm.GGUF', revision: REV });
    const bad = [
      { repo: '../etc', file: 'x.gguf' },
      { repo: 'a/b/c', file: 'x.gguf' },
      { repo: 'a/..', file: 'x.gguf' },
      { repo: 'a/b', file: '../x.gguf' },
      { repo: 'a/b', file: 'sub/../../x.gguf' },
      { repo: 'a/b', file: '/etc/x.gguf' },
      { repo: 'a/b', file: 'a\\x.gguf' },
      { repo: 'a/b', file: 'x.bin' },
      { repo: 'a/b', file: 'x.gguf', revision: '../main' },
      { repo: 'a/b', file: 'x.gguf', revision: 'refs%2Fpr' },
      { url: 'http://huggingface.co/a/b/resolve/main/x.gguf' },
      { url: 'https://huggingface.co.evil.test/a/b/resolve/main/x.gguf' },
      { url: 'https://user:pw@huggingface.co/a/b/resolve/main/x.gguf' },
      { url: 'https://evil.test/a/b/resolve/main/x.gguf' },
      { url: 'https://huggingface.co/a/b/tree/main' },
      { url: 'https://huggingface.co/a/b/resolve/main/%2e%2e/x.gguf' },
    ];
    for (const ref of bad) expect(() => parseHfRef(ref), JSON.stringify(ref)).toThrow(LocalStoreError);
  });

  it('allowlists_hf_hosts_only', () => {
    for (const ok of ['huggingface.co', 'cdn-lfs.huggingface.co', 'cdn-lfs-us-1.hf.co', 'cas-bridge.xethub.hf.co', 'us.aws.cdn.hf.co']) {
      expect(isAllowedHfHost(new URL(`https://${ok}/x`)), ok).toBe(true);
    }
    for (const bad of ['https://hf.co.evil.test/x', 'https://evilhf.co/x', 'http://cdn-lfs.hf.co/x', 'https://huggingface.com/x', 'https://u:p@cdn-lfs.hf.co/x']) {
      expect(isAllowedHfHost(new URL(bad)), bad).toBe(false);
    }
  });
});

describe('LocalModelStore', () => {
  it('nothing_downloaded_without_request', async () => {
    const hf = fakeHf();
    const { s } = store(hf.fetch);
    const library = s.library(hw, { profile: 'auto', override: null });
    expect(library.map((m) => m.id)).toEqual(['tiny-q4km']);
    expect(library[0]).toMatchObject({ installed: false, download: null, source: 'recommended', recommended: false });
    expect(s.installed()).toEqual([]);
    expect(hf.seen).toEqual([]);
  });

  it('downloads_recommended_with_progress_and_checks', async () => {
    const hf = fakeHf();
    const { s, llm, events } = store(hf.fetch);
    const installed = await s.download({ id: 'tiny-q4km' });
    expect(installed).toMatchObject({ id: 'tiny-q4km', file: 'Tiny-Q4_K_M.gguf', sha256: SHA });
    expect(readFileSync(join(llm, 'Tiny-Q4_K_M.gguf'))).toEqual(BYTES);
    expect(readdirSync(llm).filter((f) => f.includes('.part'))).toEqual([]);
    // Commit épinglé, redirection manuelle vérifiée, aucun identifiant envoyé.
    expect(hf.seen[0]!.url).toBe(`https://huggingface.co/acme/Tiny-GGUF/resolve/${REV}/Tiny-Q4_K_M.gguf`);
    for (const { init } of hf.seen) {
      expect(init.redirect).toBe('manual');
      expect(init.credentials).toBe('omit');
      const headers = new Headers(init.headers);
      expect(headers.get('authorization')).toBeNull();
      expect(headers.get('cookie')).toBeNull();
    }
    expect(new URL(hf.seen[1]!.url).host).toBe('cas-bridge.xethub.hf.co');
    expect(events.at(-1)).toEqual({ id: 'tiny-q4km', state: 'done', receivedBytes: BYTES.length, totalBytes: BYTES.length });
    expect(events.some((e) => e.state === 'verifying')).toBe(true);
    const received = events.map((e) => e.receivedBytes);
    expect([...received].sort((a, b) => a - b)).toEqual(received);
    expect(s.installed().map((m) => m.id)).toEqual(['tiny-q4km']);
    expect(s.library(hw, { profile: 'auto', override: null })[0]).toMatchObject({ installed: true, download: null });
    // Fichier valide déjà là : pas de nouveau téléchargement.
    await s.download({ id: 'tiny-q4km' });
    expect(hf.seen).toHaveLength(2);
  });

  it('refuses_foreign_redirect', async () => {
    const hf = fakeHf({ redirectTo: 'https://evil.test/steal' });
    const { s, llm, events } = store(hf.fetch);
    await expect(s.download({ id: 'tiny-q4km' })).rejects.toMatchObject({ code: 'forbidden_host' });
    expect(hf.seen.map((r) => new URL(r.url).host)).toEqual(['huggingface.co']);
    expect(existsSync(join(llm, 'Tiny-Q4_K_M.gguf'))).toBe(false);
    expect(events.at(-1)).toMatchObject({ state: 'error', error: 'forbidden_host' });
    // http (sans TLS) refusé aussi.
    const plain = fakeHf({ redirectTo: 'http://cdn-lfs.hf.co/x' });
    await expect(store(plain.fetch).s.download({ id: 'tiny-q4km' })).rejects.toMatchObject({ code: 'forbidden_host' });
  });

  it('resumes_partial_download', async () => {
    const hf = fakeHf();
    const { s, llm } = store(hf.fetch);
    mkdirSync(llm, { recursive: true });
    const half = 1_000;
    writeFileSync(join(llm, 'Tiny-Q4_K_M.gguf.part'), BYTES.subarray(0, half));
    writeFileSync(join(llm, 'Tiny-Q4_K_M.gguf.part.json'), JSON.stringify({ revision: REV, sha256: SHA, sizeBytes: BYTES.length }));
    await s.download({ id: 'tiny-q4km' });
    expect(new Headers(hf.seen[1]!.init.headers).get('range')).toBe(`bytes=${half}-`);
    expect(readFileSync(join(llm, 'Tiny-Q4_K_M.gguf'))).toEqual(BYTES);
  });

  it('restarts_when_server_ignores_range_or_part_is_stale', async () => {
    for (const { ranges, meta } of [
      { ranges: false, meta: { revision: REV, sha256: SHA, sizeBytes: BYTES.length } },
      { ranges: true, meta: { revision: 'b'.repeat(40), sha256: SHA, sizeBytes: BYTES.length } },
    ]) {
      const hf = fakeHf({ ranges });
      const { s, llm } = store(hf.fetch);
      mkdirSync(llm, { recursive: true });
      writeFileSync(join(llm, 'Tiny-Q4_K_M.gguf.part'), Buffer.from('garbage'));
      writeFileSync(join(llm, 'Tiny-Q4_K_M.gguf.part.json'), JSON.stringify(meta));
      await s.download({ id: 'tiny-q4km' });
      expect(readFileSync(join(llm, 'Tiny-Q4_K_M.gguf'))).toEqual(BYTES);
    }
  });

  it('checksum_and_size_mismatch_discard_the_file', async () => {
    for (const [body, code] of [
      [Buffer.from('GGUF' + 'y'.repeat(5_000)), 'checksum_mismatch'],
      [Buffer.concat([BYTES, Buffer.from('extra')]), 'size_mismatch'],
      [BYTES.subarray(0, 100), 'size_mismatch'],
    ] as const) {
      const { s, llm, events } = store(fakeHf({ body }).fetch);
      await expect(s.download({ id: 'tiny-q4km' }), code).rejects.toMatchObject({ code });
      expect(readdirSync(llm)).toEqual([]);
      expect(events.at(-1)).toMatchObject({ state: 'error', error: code });
    }
  });

  it('disk_space_checked_before_download', async () => {
    const hf = fakeHf();
    const { s } = store(hf.fetch, { statfs: async () => ({ bavail: 10n, bsize: 4096n }) });
    await expect(s.download({ id: 'tiny-q4km' })).rejects.toMatchObject({ code: 'disk_full' });
    expect(hf.seen).toEqual([]);
    expect(await s.freeBytes()).toBe(40_960);
  });

  it('cancel_keeps_partial_and_delete_removes', async () => {
    let release!: () => void;
    const slow = new Promise<void>((r) => (release = r));
    const hf = fakeHf({ slow });
    const { s, llm, events } = store(hf.fetch);
    const { id } = s.start({ id: 'tiny-q4km' });
    expect(id).toBe('tiny-q4km');
    // Déjà en cours : refusé.
    expect(() => s.start({ id: 'tiny-q4km' })).toThrow(expect.objectContaining({ code: 'busy' }));
    await waitFor(() => events.some((e) => e.state === 'downloading' && e.receivedBytes > 0));
    expect(s.library(hw, { profile: 'auto', override: null })[0]!.download).toMatchObject({ state: 'downloading' });
    expect(s.cancel('tiny-q4km')).toBe(true);
    release();
    await waitFor(() => events.at(-1)?.state === 'cancelled');
    expect(existsSync(join(llm, 'Tiny-Q4_K_M.gguf.part'))).toBe(true);
    expect(existsSync(join(llm, 'Tiny-Q4_K_M.gguf'))).toBe(false);
    expect(s.cancel('tiny-q4km')).toBe(false);
    expect(await s.delete('tiny-q4km')).toBe(true);
    expect(readdirSync(llm)).toEqual([]);
    // Supprimer un modèle installé.
    await s.download({ id: 'tiny-q4km' });
    expect(await s.delete('tiny-q4km')).toBe(true);
    expect(existsSync(join(llm, 'Tiny-Q4_K_M.gguf'))).toBe(false);
    expect(await s.delete('tiny-q4km')).toBe(false);
    await expect(s.delete('../../etc')).resolves.toBe(false);
  });

  it('custom_gguf_metadata_from_hf_api', async () => {
    const body = Buffer.from('GGUF custom');
    const sha = createHash('sha256').update(body).digest('hex');
    const api = {
      sha: 'c'.repeat(40),
      gated: false,
      cardData: { license: 'mit' },
      siblings: [{ rfilename: 'sub/Small-Q8_0.gguf', size: body.length, lfs: { sha256: sha, size: body.length } }],
    };
    const hf = fakeHf({ body, api });
    const { s, llm } = store(hf.fetch);
    const model = await s.download({ url: 'https://huggingface.co/Org/Small-GGUF/resolve/main/sub/Small-Q8_0.gguf' });
    expect(model).toMatchObject({
      id: 'org--small-gguf--small-q8_0',
      file: 'org--small-gguf--small-q8_0.gguf',
      repo: 'Org/Small-GGUF',
      revision: 'c'.repeat(40),
      sha256: sha,
      license: 'mit',
      source: 'custom',
    });
    expect(hf.seen[0]!.url).toBe('https://huggingface.co/api/models/Org/Small-GGUF/revision/main?blobs=true');
    expect(hf.seen[1]!.url).toBe(`https://huggingface.co/Org/Small-GGUF/resolve/${'c'.repeat(40)}/sub/Small-Q8_0.gguf`);
    expect(readFileSync(join(llm, model.file))).toEqual(body);
    // Relu par un nouveau magasin (manifeste dans le dossier des modèles).
    const again = new LocalModelStore(join(llm, '..'), { fetch: hf.fetch, statfs: bigDisk, catalog: [entry] });
    expect(again.installed().map((m) => m.id)).toEqual(['org--small-gguf--small-q8_0']);
    expect(again.find('org--small-gguf--small-q8_0')).toMatchObject({ file: 'org--small-gguf--small-q8_0.gguf' });
    const library = again.library(hw, { profile: 'auto', override: null });
    expect(library.find((m) => m.source === 'custom')).toMatchObject({ installed: true, recommended: false, tiers: [] });
    expect(await again.delete('org--small-gguf--small-q8_0')).toBe(true);
    expect(again.installed()).toEqual([]);
  });

  it('cancelled_custom_download_is_listed_and_deletable', async () => {
    let release!: () => void;
    const slow = new Promise<void>((r) => (release = r));
    const body = Buffer.from('GGUF' + 'z'.repeat(3_000));
    const api = { sha: 'f'.repeat(40), siblings: [{ rfilename: 'm.gguf', size: body.length }] };
    const { s, llm, events } = store(fakeHf({ body, api, slow }).fetch);
    const { id } = s.start({ repo: 'a/b', file: 'm.gguf' });
    await waitFor(() => events.some((e) => e.receivedBytes > 0));
    expect(s.library(hw, { profile: 'auto', override: null }).find((m) => m.id === id)).toMatchObject({
      source: 'custom',
      installed: false,
      download: { state: 'downloading' },
    });
    s.cancel(id);
    release();
    await waitFor(() => events.at(-1)?.state === 'cancelled');
    expect(readdirSync(llm).sort()).toEqual([`${id}.gguf.part`, `${id}.gguf.part.json`]);
    expect(await s.delete(id)).toBe(true);
    expect(readdirSync(llm)).toEqual([]);
  });

  it('local_simple_model_choice', async () => {
    const { s } = store(fakeHf().fetch, { catalog: undefined });
    const tierModel = s.localSimple('cpu-s', null);
    expect(tierModel).toEqual({ id: 'qwen3-1.7b-q4km', file: 'Qwen3-1.7B-Q4_K_M.gguf' });
    // Choix absent de la bibliothèque : modèle du palier.
    expect(s.localSimple('cpu-s', 'org--x--y')).toEqual(tierModel);
    expect(s.localSimple('metal-l', null).id).toBe('qwen3-8b-q4km');
  });

  it('custom_gguf_without_lfs_hash_records_computed_hash', async () => {
    const body = Buffer.from('GGUF tiny');
    const api = { sha: 'd'.repeat(40), siblings: [{ rfilename: 'm.gguf', size: body.length }] };
    const { s } = store(fakeHf({ body, api }).fetch);
    const model = await s.download({ repo: 'a/b', file: 'm.gguf' });
    expect(model).toMatchObject({ sha256: createHash('sha256').update(body).digest('hex'), shaSource: 'computed' });
  });

  it('custom_gguf_refusals', async () => {
    const cases: [unknown, number, string][] = [
      [{ sha: 'e'.repeat(40), gated: 'manual', siblings: [{ rfilename: 'm.gguf', size: 1 }] }, 200, 'gated'],
      [{ sha: 'e'.repeat(40), siblings: [] }, 200, 'not_found'],
      [{}, 404, 'not_found'],
      [{}, 401, 'gated'],
      [{ sha: 'not-a-commit', siblings: [{ rfilename: 'm.gguf', size: 1 }] }, 200, 'not_found'],
    ];
    for (const [api, apiStatus, code] of cases) {
      const hf = fakeHf({ api, apiStatus });
      await expect(store(hf.fetch).s.download({ repo: 'a/b', file: 'm.gguf' }), code).rejects.toMatchObject({ code });
      expect(hf.seen).toHaveLength(1);
    }
  });
});

async function waitFor(cond: () => boolean): Promise<void> {
  for (let i = 0; i < 200 && !cond(); i++) await new Promise((r) => setTimeout(r, 5));
  expect(cond()).toBe(true);
}
