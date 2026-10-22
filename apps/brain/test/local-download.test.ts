import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import type { HardwareInfo, LocalDownloadProgress } from '@ifa/protocol';
import { LocalModelStore, LocalStoreError, customModelId, isAllowedHfHost, parseHfRef } from '../src/models/local/download.js';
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
function fakeHf(
  opts: { body?: Buffer; ranges?: boolean; redirectTo?: string; api?: unknown; apiStatus?: number; slow?: Promise<void>; loop?: boolean; badRange?: boolean } = {},
) {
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
    if (u.host.endsWith('.hf.co') && opts.loop) {
      return new Response(null, { status: 302, headers: { location: `${url}x` } });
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
      if (start > 0) headers['content-range'] = `bytes ${opts.badRange ? 0 : start}-${body.length - 1}/${body.length}`;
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

  it('custom_ids_never_collide', () => {
    const ids = [
      { repo: 'a/b', file: 'x/m.gguf' },
      { repo: 'a/b', file: 'y/m.gguf' },
      { repo: 'A/b', file: 'm.gguf' },
      { repo: 'a/b', file: 'm.gguf' },
      { repo: 'a/b', file: 'M.gguf' },
      { repo: 'o/' + 'n'.repeat(96), file: 'a'.repeat(150) + '1.gguf' },
      { repo: 'o/' + 'n'.repeat(96), file: 'a'.repeat(150) + '2.gguf' },
    ].map((r) => customModelId({ ...r }));
    expect(new Set(ids).size).toBe(ids.length);
    for (const id of ids) {
      expect(id).toMatch(/^[a-z0-9][a-z0-9._-]{0,127}$/);
      expect(id).toContain('--');
    }
    expect(customModelId({ repo: 'Org/Small-GGUF', file: 'sub/Small-Q8_0.gguf' })).toMatch(/^org--small-gguf--sub--small-q8_0-[0-9a-f]{8}$/);
  });

  it('split_shards_refused', () => {
    expect(() => parseHfRef({ repo: 'a/b', file: 'Big-Q4_K_M-00001-of-00003.gguf' })).toThrow(LocalStoreError);
  });

  it('host_allowlist_shared_with_fetch_script', () => {
    const script = readFileSync(new URL('../../../scripts/fetch-models.mjs', import.meta.url), 'utf8');
    expect(script).toContain("from './hf-hosts.mjs'");
  });

  it('allowlists_hf_hosts_only', () => {
    for (const ok of ['huggingface.co', 'hf.co', 'cdn-lfs.huggingface.co', 'cdn-lfs-us-1.huggingface.co', 'cdn-lfs.hf.co', 'cdn-lfs-us-1.hf.co', 'cas-bridge.xethub.hf.co', 'us.aws.cdn.hf.co']) {
      expect(isAllowedHfHost(new URL(`https://${ok}/x`)), ok).toBe(true);
    }
    for (const bad of [
      'https://hf.co.evil.test/x',
      'https://evilhf.co/x',
      'http://cdn-lfs.hf.co/x',
      'https://huggingface.com/x',
      'https://u:p@cdn-lfs.hf.co/x',
      // Sous-domaines non listés : refusés (motifs exacts).
      'https://evil.hf.co/x',
      'https://spaces.huggingface.co/x',
      'https://xethub.hf.co/x',
      'https://cdn.hf.co.evil.test/x',
      'https://cdn-lfs.hf.co:8443/x',
    ]) {
      expect(isAllowedHfHost(new URL(bad)), bad).toBe(false);
    }
  });
});

describe('LocalModelStore', () => {
  it('nothing_downloaded_without_request', async () => {
    const hf = fakeHf();
    const { s } = store(hf.fetch);
    const library = s.library(hw, { profile: 'auto', override: null });
    expect(library.filter((m) => m.group !== 'embedding').map((m) => m.id)).toEqual(['tiny-q4km']);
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
    expect(s.library(hw, { profile: 'auto', override: null })[0]).toMatchObject({ installed: true, verified: true, download: null });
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
    const id = customModelId({ repo: 'Org/Small-GGUF', file: 'sub/Small-Q8_0.gguf' });
    expect(model).toMatchObject({
      id,
      file: `${id}.gguf`,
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
    expect(again.installed().map((m) => m.id)).toEqual([id]);
    expect(again.find(id)).toMatchObject({ file: `${id}.gguf` });
    const library = again.library(hw, { profile: 'auto', override: null });
    expect(library.find((m) => m.source === 'custom')).toMatchObject({ installed: true, recommended: false, tiers: [] });
    expect(await again.delete(id)).toBe(true);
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
    // Hash computed here, not from a trusted source: never shown as « Vérifié ».
    expect(s.library(hw, { profile: 'auto', override: null }).find((m) => m.source === 'custom')).toMatchObject({ installed: true, verified: false });
  });

  it('unhashed_custom_file_keeps_computed_label_and_never_resumes', async () => {
    const body = Buffer.from('GGUF tiny body');
    const api = { sha: 'd'.repeat(40), siblings: [{ rfilename: 'm.gguf', size: body.length }] };
    const hf = fakeHf({ body, api });
    const { s, llm } = store(hf.fetch);
    const id = customModelId({ repo: 'a/b', file: 'm.gguf' });
    // Fichier partiel d'une version non hachée : jamais repris.
    mkdirSync(llm, { recursive: true });
    writeFileSync(join(llm, `${id}.gguf.part`), body.subarray(0, 4));
    writeFileSync(join(llm, `${id}.gguf.part.json`), JSON.stringify({ revision: 'd'.repeat(40), sha256: null, sizeBytes: body.length }));
    const first = await s.download({ repo: 'a/b', file: 'm.gguf' });
    expect(first.shaSource).toBe('computed');
    expect(new Headers(hf.seen[2]!.init.headers).get('range')).toBeNull();
    // Déjà installé, même provenance : pas de nouveau fichier, étiquette inchangée.
    const again = await s.download({ repo: 'a/b', file: 'm.gguf' });
    expect(again).toMatchObject({ shaSource: 'computed', sha256: first.sha256 });
    expect(hf.seen.filter((r) => r.url.includes('/resolve/'))).toHaveLength(1);
  });

  it('valid_file_of_other_provenance_never_overwritten', async () => {
    const body = Buffer.from('GGUF v1');
    const sha = createHash('sha256').update(body).digest('hex');
    const v1 = { sha: 'c'.repeat(40), siblings: [{ rfilename: 'm.gguf', size: body.length, lfs: { sha256: sha, size: body.length } }] };
    const dir = tmp();
    const deps = { statfs: bigDisk, catalog: [entry] };
    await new LocalModelStore(dir, { ...deps, fetch: fakeHf({ body, api: v1 }).fetch }).download({ repo: 'a/b', file: 'm.gguf' });
    // Le dépôt a changé de commit : le fichier installé n'est pas remplacé en silence.
    const v2body = Buffer.from('GGUF v2');
    const v2 = { sha: 'e'.repeat(40), siblings: [{ rfilename: 'm.gguf', size: v2body.length, lfs: { sha256: createHash('sha256').update(v2body).digest('hex'), size: v2body.length } }] };
    const hf2 = fakeHf({ body: v2body, api: v2 });
    const s2 = new LocalModelStore(dir, { ...deps, fetch: hf2.fetch });
    await expect(s2.download({ repo: 'a/b', file: 'm.gguf' })).rejects.toMatchObject({ code: 'exists' });
    expect(hf2.seen.filter((r) => r.url.includes('/resolve/'))).toEqual([]);
    const id = customModelId({ repo: 'a/b', file: 'm.gguf' });
    expect(readFileSync(join(dir, 'llm', `${id}.gguf`))).toEqual(body);
    expect(s2.find(id)).toMatchObject({ revision: 'c'.repeat(40) });
  });

  it('unrecorded_existing_gguf_never_overwritten', async () => {
    const body = Buffer.from('GGUF expected');
    const sha = createHash('sha256').update(body).digest('hex');
    const api = { sha: 'c'.repeat(40), siblings: [{ rfilename: 'm.gguf', size: body.length, lfs: { sha256: sha, size: body.length } }] };
    const id = customModelId({ repo: 'a/b', file: 'm.gguf' });
    // Fichier inconnu du manifeste, contenu différent : refusé, laissé tel quel.
    const hf = fakeHf({ body, api });
    const { s, llm } = store(hf.fetch);
    mkdirSync(llm, { recursive: true });
    writeFileSync(join(llm, `${id}.gguf`), 'someone else');
    await expect(s.download({ repo: 'a/b', file: 'm.gguf' })).rejects.toMatchObject({ code: 'exists' });
    expect(readFileSync(join(llm, `${id}.gguf`), 'utf8')).toBe('someone else');
    expect(hf.seen.filter((r) => r.url.includes('/resolve/'))).toEqual([]);
    // Même contenu que celui attendu (empreinte égale) : adopté sans téléchargement.
    writeFileSync(join(llm, `${id}.gguf`), body);
    expect(await s.download({ repo: 'a/b', file: 'm.gguf' })).toMatchObject({ id, sha256: sha, shaSource: 'hf' });
    expect(hf.seen.filter((r) => r.url.includes('/resolve/'))).toEqual([]);
    expect(s.find(id)).toBeDefined();
    // Modèle recommandé : fichier de mauvaise taille déjà là → refusé aussi.
    writeFileSync(join(llm, 'Tiny-Q4_K_M.gguf'), 'short');
    await expect(s.download({ id: 'tiny-q4km' })).rejects.toMatchObject({ code: 'exists' });
    expect(readFileSync(join(llm, 'Tiny-Q4_K_M.gguf'), 'utf8')).toBe('short');
  });

  it('concurrent_completions_keep_every_manifest_entry', async () => {
    const body = Buffer.from('GGUF shared');
    const api = { sha: 'f'.repeat(40), siblings: [{ rfilename: 'm.gguf', size: body.length }] };
    const { s } = store(fakeHf({ body, api }).fetch);
    const repos = ['a/b', 'a/c', 'a/d', 'a/e'];
    await Promise.all(repos.map((repo) => s.download({ repo, file: 'm.gguf' })));
    expect(s.installed().map((m) => m.repo).sort()).toEqual(repos);
    // Suppression pendant qu'un autre téléchargement se termine : chacun garde son effet.
    await Promise.all([s.delete(customModelId({ repo: 'a/b', file: 'm.gguf' })), s.download({ repo: 'a/f', file: 'm.gguf' })]);
    expect(s.installed().map((m) => m.repo).sort()).toEqual(['a/c', 'a/d', 'a/e', 'a/f']);
  });

  it('concurrent_downloads_share_the_disk_check', async () => {
    let release!: () => void;
    const slow = new Promise<void>((r) => (release = r));
    const second: LocalModelEntry = { ...entry, id: 'tiny2-q4km', file: 'Tiny2-Q4_K_M.gguf' };
    const free = BigInt(BYTES.length + Math.floor(BYTES.length / 4) + 512 * 1024 * 1024);
    const { s, events } = store(fakeHf({ slow }).fetch, { catalog: [entry, second], statfs: async () => ({ bavail: free, bsize: 1n }) });
    s.start({ id: 'tiny-q4km' });
    await waitFor(() => events.some((e) => e.id === 'tiny-q4km' && e.receivedBytes > 0));
    await expect(s.download({ id: 'tiny2-q4km' })).rejects.toMatchObject({ code: 'disk_full' });
    release();
    await waitFor(() => events.some((e) => e.id === 'tiny-q4km' && e.state === 'done'));
  });

  it('redirect_hop_limit_and_wrong_content_range', async () => {
    await expect(store(fakeHf({ loop: true }).fetch).s.download({ id: 'tiny-q4km' })).rejects.toMatchObject({ code: 'network' });
    const hf = fakeHf({ badRange: true });
    const { s, llm } = store(hf.fetch);
    mkdirSync(llm, { recursive: true });
    writeFileSync(join(llm, 'Tiny-Q4_K_M.gguf.part'), BYTES.subarray(0, 100));
    writeFileSync(join(llm, 'Tiny-Q4_K_M.gguf.part.json'), JSON.stringify({ revision: REV, sha256: SHA, sizeBytes: BYTES.length }));
    await expect(s.download({ id: 'tiny-q4km' })).rejects.toMatchObject({ code: 'network' });
    expect(existsSync(join(llm, 'Tiny-Q4_K_M.gguf'))).toBe(false);
  });

  it('custom_gguf_refusals', async () => {
    const cases: [unknown, number, string][] = [
      [{ sha: 'e'.repeat(40), gated: 'manual', siblings: [{ rfilename: 'm.gguf', size: 1 }] }, 200, 'gated'],
      [{ sha: 'e'.repeat(40), siblings: [] }, 200, 'not_found'],
      [{}, 404, 'not_found'],
      [{}, 401, 'gated'],
      [{ sha: 'not-a-commit', siblings: [{ rfilename: 'm.gguf', size: 1 }] }, 200, 'not_found'],
      // Taille inconnue : refusé (espace disque non vérifiable).
      [{ sha: 'e'.repeat(40), siblings: [{ rfilename: 'm.gguf' }] }, 200, 'unknown_size'],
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
