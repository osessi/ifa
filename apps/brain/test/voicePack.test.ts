import { createHash } from 'node:crypto';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import type { LocalDownloadProgress } from '@ifa/protocol';
import { LocalStoreError, downloadVerified } from '../src/models/local/download.js';
import { ASR_PACK_IDS, VOICE_PACK_IDS, VoicePack, voicePackEntries, type VoicePackEntry } from '../src/models/voicePack.js';
import { useTempDir } from './helpers.js';

const tmp = useTempDir();
const sha = (b: Buffer) => createHash('sha256').update(b).digest('hex');
const GIB = 1024 ** 3;

/** In-memory model hosts: `https://github.com/m/<name>` → 302 → release-assets CDN serving `files[name]`. */
function fakeHosts(files: Record<string, Buffer>, opts: { ranges?: boolean; redirectTo?: string; extra?: number; cut?: number } = {}) {
  const seen: { url: string; range: string | null }[] = [];
  const fetch = (async (input: string | URL | Request, init: RequestInit = {}) => {
    const url = new URL(String(input));
    const range = new Headers(init.headers).get('range');
    seen.push({ url: url.toString(), range });
    const name = url.pathname.split('/').pop()!;
    if (url.host === 'github.com') {
      return new Response(null, { status: 302, headers: { location: opts.redirectTo ?? `https://release-assets.githubusercontent.com/a/${name}` } });
    }
    if (url.host === 'release-assets.githubusercontent.com' && files[name]) {
      let body = files[name]!;
      if (opts.extra) body = Buffer.concat([body, Buffer.alloc(opts.extra, 1)]);
      let start = 0;
      if (range && opts.ranges !== false) start = Number(/^bytes=(\d+)-$/.exec(range)![1]);
      let slice = body.subarray(start);
      if (opts.cut !== undefined) slice = slice.subarray(0, opts.cut);
      const headers: Record<string, string> = {};
      if (start > 0) headers['content-range'] = `bytes ${start}-${body.length - 1}/${body.length}`;
      return new Response(new Uint8Array(slice), { status: start > 0 ? 206 : 200, headers });
    }
    return new Response('nope', { status: 404 });
  }) as typeof globalThis.fetch;
  return { fetch, seen };
}

function entry(id: string, file: string, body: Buffer): VoicePackEntry {
  return { id, file, url: `https://github.com/m/${file}`, sha256: sha(body), sizeBytes: body.length };
}

const BODY = Buffer.from('model-bytes-'.repeat(400));

async function download(opts: Partial<Parameters<typeof downloadVerified>[0]> & { fetch: typeof globalThis.fetch }) {
  const dir = tmp();
  const dest = join(dir, 'm.onnx');
  const progress: number[] = [];
  const run = downloadVerified({
    url: 'https://github.com/m/m.onnx',
    dest,
    sha256: sha(BODY),
    sizeBytes: BODY.length,
    signal: new AbortController().signal,
    onProgress: (p) => progress.push(p.received),
    ...opts,
  });
  return { dir, dest, run, progress };
}

async function code(p: Promise<unknown>): Promise<string> {
  try {
    await p;
  } catch (e) {
    if (e instanceof LocalStoreError) return e.code;
    throw e;
  }
  return 'ok';
}

describe('downloadVerified', () => {
  it('downloads_follows_allowed_redirect_and_renames', async () => {
    const { fetch, seen } = fakeHosts({ 'm.onnx': BODY });
    const { dest, run } = await download({ fetch });
    await run;
    expect(readFileSync(dest)).toEqual(BODY);
    expect(existsSync(`${dest}.partial`)).toBe(false);
    expect(seen.map((s) => new URL(s.url).host)).toEqual(['github.com', 'release-assets.githubusercontent.com']);
  });

  it('hash_mismatch_deletes_and_never_ready', async () => {
    const { fetch } = fakeHosts({ 'm.onnx': Buffer.from(BODY).fill(7, 0, 10) });
    const { dest, run } = await download({ fetch });
    expect(await code(run)).toBe('hash_mismatch');
    expect(existsSync(dest)).toBe(false);
    expect(existsSync(`${dest}.partial`)).toBe(false);
  });

  it('partial_download_resumes_and_reverifies', async () => {
    const { fetch, seen } = fakeHosts({ 'm.onnx': BODY });
    const dir = tmp();
    const dest = join(dir, 'm.onnx');
    writeFileSync(`${dest}.partial`, BODY.subarray(0, 1000));
    await downloadVerified({ url: 'https://github.com/m/m.onnx', dest, sha256: sha(BODY), sizeBytes: BODY.length, signal: new AbortController().signal, onProgress: () => {}, fetch });
    expect(seen.at(-1)!.range).toBe('bytes=1000-');
    expect(readFileSync(dest)).toEqual(BODY);

    // A tampered partial is caught by the hash over the whole file, then deleted.
    const dest2 = join(dir, 'n.onnx');
    writeFileSync(`${dest2}.partial`, Buffer.alloc(1000, 9));
    const { fetch: fetch2 } = fakeHosts({ 'n.onnx': BODY });
    const run = downloadVerified({ url: 'https://github.com/m/n.onnx', dest: dest2, sha256: sha(BODY), sizeBytes: BODY.length, signal: new AbortController().signal, onProgress: () => {}, fetch: fetch2 });
    expect(await code(run)).toBe('hash_mismatch');
    expect(existsSync(`${dest2}.partial`)).toBe(false);
    expect(existsSync(dest2)).toBe(false);
  });

  it('server_ignoring_range_restarts_from_zero', async () => {
    const { fetch } = fakeHosts({ 'm.onnx': BODY }, { ranges: false });
    const dir = tmp();
    const dest = join(dir, 'm.onnx');
    writeFileSync(`${dest}.partial`, BODY.subarray(0, 1000));
    await downloadVerified({ url: 'https://github.com/m/m.onnx', dest, sha256: sha(BODY), sizeBytes: BODY.length, signal: new AbortController().signal, onProgress: () => {}, fetch });
    expect(readFileSync(dest)).toEqual(BODY);
  });

  it('redirect_off_allowlist_refused', async () => {
    const { fetch, seen } = fakeHosts({ 'm.onnx': BODY }, { redirectTo: 'https://evil.example.com/m.onnx' });
    const { dest, run } = await download({ fetch });
    expect(await code(run)).toBe('forbidden_host');
    expect(seen.some((s) => s.url.includes('evil'))).toBe(false);
    expect(existsSync(dest)).toBe(false);
    // Look-alike hosts are refused too.
    for (const bad of ['https://github.com.evil.io/x', 'https://evilgithub.com/x', 'https://huggingface.co.evil.io/x', 'https://user@github.com/x', 'https://github.com:8443/x']) {
      const { fetch: f, seen: s } = fakeHosts({ 'm.onnx': BODY });
      const r = downloadVerified({ url: bad, dest, sha256: sha(BODY), sizeBytes: BODY.length, signal: new AbortController().signal, onProgress: () => {}, fetch: f });
      expect(await code(r), bad).toBe('forbidden_host');
      expect(s).toEqual([]);
    }
  });

  it('http_refused', async () => {
    const { fetch, seen } = fakeHosts({ 'm.onnx': BODY });
    const { run } = await download({ fetch, url: 'http://github.com/m/m.onnx' });
    expect(await code(run)).toBe('forbidden_host');
    expect(seen).toEqual([]);
    const { fetch: f2 } = fakeHosts({ 'm.onnx': BODY }, { redirectTo: 'http://release-assets.githubusercontent.com/a/m.onnx' });
    const { run: run2 } = await download({ fetch: f2 });
    expect(await code(run2)).toBe('forbidden_host');
  });

  it('oversize_body_aborted', async () => {
    const { fetch } = fakeHosts({ 'm.onnx': BODY }, { extra: 64 * 1024 });
    const { dest, run } = await download({ fetch });
    expect(await code(run)).toBe('size_mismatch');
    expect(existsSync(dest)).toBe(false);
    expect(existsSync(`${dest}.partial`)).toBe(false);
  });

  it('short_body_keeps_the_partial_for_a_resume', async () => {
    const { fetch } = fakeHosts({ 'm.onnx': BODY }, { cut: 100 });
    const { dest, run } = await download({ fetch });
    expect(await code(run)).toBe('network');
    expect(readFileSync(`${dest}.partial`).length).toBe(100);
    expect(existsSync(dest)).toBe(false);
  });
});

describe('voice pack', () => {
  const files = {
    a: Buffer.from('silero'.repeat(100)),
    b: Buffer.from('wespeaker'.repeat(100)),
    small: Buffer.from('whisper-small'.repeat(100)),
    base: Buffer.from('whisper-base'.repeat(100)),
  };
  const catalog: VoicePackEntry[] = [
    entry('silero_vad', 'a.onnx', files.a),
    entry('wespeaker_resnet34', 'b.onnx', files.b),
    entry('whisper_small_q5_1', 'small.bin', files.small),
    entry('whisper_base', 'base.bin', files.base),
  ];
  const served = { 'a.onnx': files.a, 'b.onnx': files.b, 'small.bin': files.small, 'base.bin': files.base };

  function pack(over: { fetch?: typeof globalThis.fetch; free?: number } = {}) {
    const dir = tmp();
    const events: LocalDownloadProgress[] = [];
    let ready = 0;
    const p = new VoicePack(dir, {
      fetch: over.fetch ?? fakeHosts(served).fetch,
      statfs: async () => ({ bavail: BigInt(over.free ?? 10 * GIB), bsize: 1n }),
      catalog,
      onProgress: (e) => events.push(e),
      onReady: () => ready++,
    });
    return { p, dir, events, ready: () => ready };
  }

  it('whisper_follows_profile', () => {
    const ids = (profile: Parameters<typeof voicePackEntries>[0]) => voicePackEntries(profile).map((e) => e.id);
    expect(ids('auto')).toEqual([...VOICE_PACK_IDS, 'whisper_small_q5_1']);
    expect(ids('reactive')).toEqual([...VOICE_PACK_IDS, 'whisper_small_q5_1']);
    expect(ids('ultralight')).toEqual([...VOICE_PACK_IDS, 'whisper_base']);
    // Every pinned entry carries a size and an https URL.
    for (const e of voicePackEntries('auto').concat(voicePackEntries('ultralight'))) {
      expect(e.sizeBytes, e.id).toBeGreaterThan(0);
      expect(e.sha256, e.id).toMatch(/^[0-9a-f]{64}$/);
      expect(new URL(e.url).protocol).toBe('https:');
    }
  });

  it('status_reports_missing_present_and_verified', async () => {
    const { p, dir } = pack();
    writeFileSync(join(dir, 'a.onnx'), files.a);
    writeFileSync(join(dir, 'b.onnx'), Buffer.alloc(files.b.length, 1));
    const s = await p.status('ultralight');
    expect(s.files).toEqual([
      { id: 'silero_vad', sizeBytes: files.a.length, present: true, verified: true },
      { id: 'wespeaker_resnet34', sizeBytes: files.b.length, present: true, verified: false },
      { id: 'whisper_base', sizeBytes: files.base.length, present: false, verified: false },
    ]);
    expect(s.missingBytes).toBe(files.b.length + files.base.length);
    expect(s.freeBytes).toBe(10 * GIB);
    expect(s.downloading).toBe(false);
  });

  it('switching_profile_drops_the_other_whisper_once_complete', async () => {
    const { p, dir } = pack();
    writeFileSync(join(dir, 'small.bin'), files.small);
    writeFileSync(join(dir, 'small.bin.partial'), files.small.subarray(0, 10));
    writeFileSync(join(dir, 'unrelated.bin'), 'not ours to judge');
    await p.download('ultralight');
    await p.settled();
    expect(readFileSync(join(dir, 'base.bin'))).toEqual(files.base);
    expect(existsSync(join(dir, 'small.bin'))).toBe(false);
    expect(existsSync(join(dir, 'small.bin.partial'))).toBe(false);
    expect(existsSync(join(dir, 'unrelated.bin'))).toBe(true);
  });

  it('a_failed_pack_keeps_the_other_whisper', async () => {
    const { p, dir } = pack({ fetch: fakeHosts({ 'a.onnx': files.a }).fetch });
    writeFileSync(join(dir, 'small.bin'), files.small);
    await p.download('ultralight');
    await p.settled();
    expect(existsSync(join(dir, 'small.bin'))).toBe(true);
  });

  it('disk_full_refused_before_start', async () => {
    const { fetch, seen } = fakeHosts(served);
    const { p, events } = pack({ fetch, free: GIB + 100 });
    expect(await p.download('auto')).toEqual({ error: 'disk_full' });
    expect(seen).toEqual([]);
    expect(events).toEqual([]);
  });

  it('models_ready_sent_once_all_verified', async () => {
    const { p, dir, events, ready } = pack();
    writeFileSync(join(dir, 'b.onnx'), Buffer.alloc(files.b.length, 1)); // tampered: replaced
    expect(await p.download('auto')).toEqual({ started: true });
    expect(await p.download('auto')).toEqual({ error: 'busy' });
    await p.settled();
    expect(ready()).toBe(1);
    expect(readFileSync(join(dir, 'b.onnx'))).toEqual(files.b);
    expect(existsSync(join(dir, 'base.bin'))).toBe(false);
    const last = events.at(-1)!;
    expect(last).toMatchObject({ id: 'voice_pack', state: 'done' });
    expect(events.every((e) => e.id === 'voice_pack')).toBe(true);
    expect((await p.status('auto')).missingBytes).toBe(0);
  });

  it('a_failed_file_stops_the_pack_without_ready', async () => {
    const bad = { ...served, 'small.bin': Buffer.alloc(files.small.length, 3) };
    const { p, events, ready } = pack({ fetch: fakeHosts(bad).fetch });
    await p.download('auto');
    await p.settled();
    expect(ready()).toBe(0);
    expect(events.at(-1)).toMatchObject({ id: 'voice_pack', state: 'error', error: 'hash_mismatch' });
  });

  it('cancel_stops_and_keeps_partials', async () => {
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    const base = fakeHosts(served).fetch;
    const fetch = (async (input: string | URL | Request, init?: RequestInit) => {
      await gate;
      return base(input, init);
    }) as typeof globalThis.fetch;
    const { p, events, ready } = pack({ fetch });
    await p.download('auto');
    expect(p.cancel()).toBe(true);
    release();
    await p.settled();
    expect(ready()).toBe(0);
    expect(events.at(-1)).toMatchObject({ id: 'voice_pack', state: 'cancelled' });
    expect(p.cancel()).toBe(false);
  });

  it('asr_pack_downloads_on_request_and_keeps_the_whispers', async () => {
    const asr = Object.fromEntries(ASR_PACK_IDS.filter((id) => id !== 'wespeaker_resnet34').map((id) => [`${id}.onnx`, Buffer.from(id.repeat(50))]));
    const asrCatalog = [...catalog, ...Object.entries(asr).map(([file, body]) => entry(file.replace('.onnx', ''), file, body))];
    const dir = tmp();
    const events: LocalDownloadProgress[] = [];
    let ready = 0;
    const p = new VoicePack(dir, {
      pack: 'asr',
      fetch: fakeHosts({ ...served, ...asr }).fetch,
      statfs: async () => ({ bavail: BigInt(10 * GIB), bsize: 1n }),
      catalog: asrCatalog,
      onProgress: (e) => events.push(e),
      onReady: () => ready++,
    });
    writeFileSync(join(dir, 'small.bin'), files.small);
    writeFileSync(join(dir, 'base.bin'), files.base);
    expect((await p.status('auto')).files.map((f) => f.id)).toEqual([...ASR_PACK_IDS]);
    await p.download('ultralight');
    await p.settled();
    expect(ready).toBe(1);
    expect((await p.status('auto')).missingBytes).toBe(0);
    // The whispers belong to the voice pack: an ASR download never removes them.
    expect(existsSync(join(dir, 'small.bin'))).toBe(true);
    expect(existsSync(join(dir, 'base.bin'))).toBe(true);
    expect(events.every((e) => e.id === 'asr_pack')).toBe(true);
    expect(events.at(-1)).toMatchObject({ state: 'done' });
  });

  it('asr_pack_pins_are_complete', async () => {
    const models = JSON.parse(readFileSync(new URL('../../../scripts/models.json', import.meta.url), 'utf8')) as Array<VoicePackEntry & { group?: string; license?: string }>;
    for (const id of ASR_PACK_IDS) {
      const e = models.find((m) => m.id === id)!;
      expect(e, id).toBeDefined();
      expect(e.sizeBytes, id).toBeGreaterThan(0);
      expect(e.sha256, id).toMatch(/^[0-9a-f]{64}$/);
      expect(new URL(e.url).host, id).toMatch(/^(huggingface\.co|github\.com)$/);
      expect(['CC-BY-4.0', 'MIT']).toContain(e.license);
    }
    const total = ASR_PACK_IDS.reduce((sum, id) => sum + models.find((m) => m.id === id)!.sizeBytes, 0);
    expect(total).toBeGreaterThan(650e6);
    expect(total).toBeLessThan(750e6);
  });
});
