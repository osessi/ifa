import { createHash } from 'node:crypto';
import { closeSync, existsSync, ftruncateSync, mkdirSync, openSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { STT_ERROR_CODE, sttDownloadId, sttModelEntrySchema, type HardwareInfo, type LocalDownloadProgress } from '@ifa/protocol';
import modelsJson from '../../../scripts/models.json' with { type: 'json' };
import { STT_CHOICE_KEYS, STT_MODELS, SttLibraryError, SttLibraryStore, fitsMemory, machineClass, recommend, speedOn, type SttCatalogModel } from '../src/models/sttLibrary.js';
import type { VoicePackEntry } from '../src/models/voicePack.js';
import { HARDWARE, brainHarness } from './fakes/brainRpc.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const sha = (b: Buffer) => createHash('sha256').update(b).digest('hex');

const hw = (over: Partial<HardwareInfo> = {}): HardwareInfo => ({
  os: 'macos',
  arch: 'x86_64',
  appleSilicon: false,
  ramGb: 16,
  physicalCores: 8,
  gpu: 'none',
  vramGb: null,
  onBattery: false,
  cpuBrand: 'test',
  ...over,
});
const INTEL = hw();
const APPLE = hw({ arch: 'aarch64', appleSilicon: true, gpu: 'metal' });
const WINDOWS = hw({ os: 'windows', ramGb: 16 });
const settings = (values: Record<string, unknown> = {}) => ({ get: (k: string) => values[k] ?? null });

/** Product licences Ifa may offer without a warning (weights usable in a product, attribution kept). */
const PRODUCT_LICENCES = new Set(['CC-BY-4.0', 'MIT', 'Apache-2.0', 'OpenMDW-1.1', 'NVIDIA-Open-Model-License']);

describe('transcription catalog', () => {
  const pins = modelsJson as Array<{ id: string; file?: string; url?: string; sha256?: string; sizeBytes?: number; license?: string; note?: string }>;

  it('every_model_file_is_pinned_at_a_fixed_revision', () => {
    for (const m of STT_MODELS) {
      expect(Object.keys(m.files).length, m.id).toBeGreaterThan(0);
      for (const id of Object.values(m.files)) {
        const e = pins.find((p) => p.id === id);
        expect(e, `${m.id}: ${id}`).toBeDefined();
        expect(e!.sha256, id).toMatch(/^[0-9a-f]{64}$/);
        expect(e!.sizeBytes, id).toBeGreaterThan(0);
        // A commit, never a branch: the pinned bytes cannot change under the same URL.
        expect(e!.url, id).toMatch(/^https:\/\/huggingface\.co\/[\w.-]+\/[\w.-]+\/resolve\/[0-9a-f]{40}\//);
      }
    }
  });

  it('file_names_are_unique_and_ids_too', () => {
    const files = pins.filter((p) => p.file && !('extract' in p)).map((p) => p.file!);
    expect(new Set(files).size).toBe(files.length);
    expect(new Set(STT_MODELS.map((m) => m.id)).size).toBe(STT_MODELS.length);
  });

  it('licences_gate_product_use', () => {
    for (const m of STT_MODELS) {
      expect(m.use === 'product', `${m.id}: ${m.licence}`).toBe(PRODUCT_LICENCES.has(m.licence));
      // Attribution travels with every non-MIT/Apache file (About lists the licence, the note the source).
      for (const id of Object.values(m.files)) {
        const e = pins.find((p) => p.id === id)!;
        expect(e.license, id).toBe(m.licence);
        if (!['MIT', 'Apache-2.0'].includes(m.licence)) expect(e.note, id).toBeTruthy();
      }
    }
    expect(STT_MODELS.find((m) => m.id === 'sense_voice_small')!.use).toBe('personal');
  });

  it('describes_every_model_fully', () => {
    for (const m of STT_MODELS) {
      expect(m.languages.length, m.id).toBeGreaterThan(0);
      expect(m.uses.length, m.id).toBeGreaterThan(0);
      expect(m.ramMb, m.id).toBeGreaterThan(0);
      expect(m.speedIntel ?? m.speedReference, m.id).toBeGreaterThan(0);
      expect(['sherpa', 'whisper']).toContain(m.engine);
    }
    // The « Ifa » commands' whispers are library models under the same pinned files.
    expect(STT_MODELS.find((m) => m.id === 'whisper_small')!.files.model).toBe('whisper_small_q5_1');
    expect(STT_MODELS.find((m) => m.id === 'whisper_base')!.files.model).toBe('whisper_base');
  });
});

describe('recommendation', () => {
  it('picks_parakeet_on_macs_for_french', () => {
    for (const machine of [INTEL, APPLE]) {
      expect(recommend('dictation', machine)).toBe('parakeet_tdt_v3');
      expect(recommend('meetings', machine)).toBe('parakeet_tdt_v3');
    }
  });

  it('falls_back_to_whisper_where_sherpa_is_not_linked', () => {
    expect(recommend('dictation', WINDOWS)).toBe('whisper_small');
    expect(recommend('meetings', WINDOWS)).toBe('whisper_large_v3_turbo');
    expect(recommend('meetings', { ...WINDOWS, ramGb: 4 })).not.toBe('whisper_large_v3_turbo');
  });

  it('small_memory_gets_a_smaller_model', () => {
    const small = { ...INTEL, ramGb: 4 };
    const pick = STT_MODELS.find((m) => m.id === recommend('dictation', small))!;
    expect(pick.id).not.toBe('parakeet_tdt_v3');
    expect(fitsMemory(pick, 4)).toBe(true);
    expect(pick.languages).toContain('fr');
  });

  it('english_has_its_own_pick', () => {
    expect(STT_MODELS.find((m) => m.id === recommend('dictation', APPLE, 'en'))!.languages).toContain('en');
  });

  it('never_recommends_personal_or_streaming_models', () => {
    const fake = (id: string, over: Partial<SttCatalogModel>): SttCatalogModel => ({
      id,
      label: id,
      engine: 'sherpa',
      kind: 'transducer',
      files: {},
      languages: ['fr'],
      streaming: false,
      timestamps: true,
      licence: 'MIT',
      use: 'product',
      params: '1M',
      ramMb: 100,
      werFr: 5,
      werEn: null,
      speedIntel: 10,
      speedReference: 10,
      uses: ['dictation', 'meetings'],
      ...over,
    });
    const catalog = [
      fake('personal', { use: 'personal', werFr: 1 }),
      fake('live', { streaming: true, werFr: 1 }),
      fake('slow_best', { werFr: 4, speedIntel: 2 }),
      fake('close_fast', { werFr: 5.5, speedIntel: 30 }),
      fake('accurate', { werFr: 4.5, speedIntel: 8 }),
    ];
    // Within a point of the best one that is fast enough, the fastest wins.
    expect(recommend('dictation', INTEL, 'fr', catalog)).toBe('close_fast');
    // Meetings accept slower models (the best is then within reach); those without word times
    // only when nothing has them.
    expect(recommend('meetings', INTEL, 'fr', catalog)).toBe('accurate');
    expect(recommend('meetings', INTEL, 'fr', [fake('untimed', { timestamps: false, werFr: 3 }), fake('timed', { werFr: 9 })])).toBe('timed');
  });

  it('speed_is_measured_on_intel_and_referenced_elsewhere', () => {
    const p = STT_MODELS.find((m) => m.id === 'parakeet_tdt_v3')!;
    expect(speedOn(p, 'intel_mac')).toEqual({ x: p.speedIntel, measured: true });
    expect(speedOn(p, machineClass(APPLE))).toEqual({ x: p.speedReference, measured: false });
    expect(machineClass(WINDOWS)).toBe('windows');
  });
});

/** In-memory Hugging Face: `/resolve/<rev>/<file>` serves `files[file]`. */
function fakeHf(files: Record<string, Buffer>) {
  return (async (input: string | URL | Request) => {
    const name = new URL(String(input)).pathname.split('/').pop()!;
    return files[name] ? new Response(new Uint8Array(files[name]!)) : new Response('nope', { status: 404 });
  }) as typeof globalThis.fetch;
}

function setup(dir: string) {
  const bodies: Record<string, Buffer> = {};
  const pin = (id: string, file: string): VoicePackEntry => {
    const body = Buffer.from(`${id}-`.repeat(50));
    bodies[file] = body;
    return { id, file, url: `https://huggingface.co/o/r/resolve/${'a'.repeat(40)}/${file}`, sha256: sha(body), sizeBytes: body.length };
  };
  const pins = [
    pin('tiny_enc', 'tiny-enc.ort'),
    pin('base_enc', 'base-enc.ort'),
    pin('shared_tokens', 'tokens.txt'),
    pin('silero_vad', 'silero_vad.onnx'),
    pin('openwakeword_melspectrogram', 'mel.onnx'),
    pin('openwakeword_embedding', 'emb.onnx'),
    pin('wespeaker_resnet34', 'wespeaker.onnx'),
    pin('whisper_small_q5_1', 'ggml-small-q5_1.bin'),
    pin('personal_model', 'personal.onnx'),
  ];
  const model = (id: string, files: Record<string, string>, over: Partial<SttCatalogModel> = {}): SttCatalogModel => ({
    ...STT_MODELS[0]!,
    id,
    label: id,
    files,
    // Never the recommendation: a stored choice is the only way to serve one.
    werFr: null,
    ...over,
  });
  const catalog = [
    model('tiny', { encoder: 'tiny_enc', tokens: 'shared_tokens' }),
    model('base', { encoder: 'base_enc', tokens: 'shared_tokens' }),
    model('whisper_small', { model: 'whisper_small_q5_1' }, { engine: 'whisper' }),
    model('personal', { model: 'personal_model' }, { use: 'personal', licence: 'FunASR-Model-License-1.1' }),
  ];
  const progress: LocalDownloadProgress[] = [];
  const ready: string[] = [];
  const lib = new SttLibraryStore(dir, {
    fetch: fakeHf(bodies),
    statfs: async () => ({ bavail: 100n * 1024n ** 3n, bsize: 1n }),
    catalog,
    pins,
    onProgress: (p) => progress.push(p),
    onReady: (id) => ready.push(id),
  });
  return { lib, progress, ready, bodies, catalog };
}

describe('SttLibraryStore', () => {
  it('downloads_on_request_with_its_own_progress_id', async () => {
    const dir = tmp();
    const { lib, progress, ready, bodies } = setup(dir);
    expect(lib.installed('tiny')).toBe(false);
    await expect(lib.download('tiny', INTEL)).resolves.toEqual({ started: true });
    await lib.settled();
    expect(readFileSync(join(dir, 'tiny-enc.ort'))).toEqual(bodies['tiny-enc.ort']);
    expect(lib.installed('tiny')).toBe(true);
    expect(progress.at(-1)).toMatchObject({ id: sttDownloadId('tiny'), state: 'done' });
    expect(ready).toEqual(['tiny']);
    const listed = await lib.list(INTEL, settings(), 'auto');
    for (const m of listed.models) sttModelEntrySchema.parse(m);
    expect(listed.models.find((m) => m.id === 'tiny')).toMatchObject({ installed: true, missingBytes: 0 });
  });

  it('personal_use_models_need_the_owners_acknowledgement', async () => {
    const { lib } = setup(tmp());
    await expect(lib.download('personal', INTEL)).rejects.toEqual(new SttLibraryError('personal_use'));
    await expect(lib.download('personal', INTEL, true)).resolves.toEqual({ started: true });
    await lib.settled();
    expect(lib.installed('personal')).toBe(true);
  });

  it('sherpa_models_are_refused_where_the_engine_is_missing', async () => {
    const { lib } = setup(tmp());
    await expect(lib.download('tiny', WINDOWS)).rejects.toEqual(new SttLibraryError('unavailable'));
    await expect(lib.download('nope', INTEL)).rejects.toEqual(new SttLibraryError('unknown_model'));
    const listed = await lib.list(WINDOWS, settings(), 'auto');
    expect(listed.models.find((m) => m.id === 'tiny')!.available).toBe(false);
    expect(listed.models.find((m) => m.id === 'whisper_small')!.available).toBe(true);
  });

  it('delete_keeps_files_another_installed_model_uses', async () => {
    const dir = tmp();
    const { lib } = setup(dir);
    await lib.download('tiny', INTEL);
    await lib.settled();
    await lib.download('base', INTEL);
    await lib.settled();
    expect(await lib.delete('tiny', 'auto')).toBe(true);
    expect(existsSync(join(dir, 'tiny-enc.ort'))).toBe(false);
    expect(existsSync(join(dir, 'tokens.txt'))).toBe(true);
    expect(lib.installed('base')).toBe(true);
    expect(await lib.delete('base', 'auto')).toBe(true);
    expect(existsSync(join(dir, 'tokens.txt'))).toBe(false);
  });

  it('the_commands_whisper_is_never_deleted_here', async () => {
    const dir = tmp();
    const { lib, bodies } = setup(dir);
    writeFileSync(join(dir, 'ggml-small-q5_1.bin'), bodies['ggml-small-q5_1.bin']!);
    await expect(lib.delete('whisper_small', 'auto')).rejects.toEqual(new SttLibraryError('commands'));
    expect(existsSync(join(dir, 'ggml-small-q5_1.bin'))).toBe(true);
    const listed = await lib.list(INTEL, settings(), 'auto');
    expect(listed.models.find((m) => m.id === 'whisper_small')).toMatchObject({ commands: true, installed: true });
  });

  it('a_choice_needs_an_installed_model_for_that_use', async () => {
    const dir = tmp();
    const { lib, catalog } = setup(dir);
    expect(() => lib.validateChoice('dictation', 'tiny', INTEL)).toThrow(new SttLibraryError('not_installed'));
    await lib.download('tiny', INTEL);
    await lib.settled();
    lib.validateChoice('dictation', 'tiny', INTEL);
    expect(() => lib.validateChoice('dictation', 'tiny', WINDOWS)).toThrow(new SttLibraryError('unavailable'));
    // The stored choice serves only while installed; otherwise the recommendation does.
    const s = settings({ [STT_CHOICE_KEYS.dictation]: 'tiny' });
    expect(lib.chosen('dictation', INTEL, s)).toBe('tiny');
    expect(recommend('dictation', INTEL, 'fr', catalog)).toBe('whisper_small');
    expect(lib.chosen('dictation', INTEL, settings({ [STT_CHOICE_KEYS.dictation]: 'personal' }))).toBe('whisper_small');
    await lib.delete('tiny', 'auto');
    expect(lib.chosen('dictation', INTEL, s)).toBe('whisper_small');
  });

  it('one_download_at_a_time', async () => {
    const { lib } = setup(tmp());
    await lib.download('tiny', INTEL);
    await expect(lib.download('base', INTEL)).rejects.toEqual(new SttLibraryError('busy'));
    await lib.settled();
  });
});

describe('models.stt.* over RPC', () => {
  const { brain } = brainHarness(tmp);

  it('lists_refuses_with_codes_and_stores_a_valid_choice', async () => {
    const b = brain();
    const modelsDir = join(tmp(), 'models');
    expect((await b.call('brain.init', { dbPath: join(tmp(), 'ifa.db'), dbKeyHex: KEY_A, hardware: HARDWARE, modelsDir })).result).toEqual({ ok: true });
    const listed = (await b.call('models.stt.list')).result;
    expect(listed.models).toHaveLength(STT_MODELS.length);
    expect(listed.chosen).toEqual({ dictation: 'parakeet_tdt_v3', meetings: 'parakeet_tdt_v3' });
    const refused = async (method: string, params: object) => (await b.call(method, params)).error;
    expect(await refused('models.stt.download', { id: 'sense_voice_small' })).toMatchObject({ code: STT_ERROR_CODE, message: 'personal_use' });
    expect(await refused('models.stt.choose', { use: 'dictation', id: 'canary_180m_flash' })).toMatchObject({ code: STT_ERROR_CODE, message: 'not_installed' });
    expect(await refused('models.stt.choose', { use: 'meetings', id: 'nope' })).toMatchObject({ code: STT_ERROR_CODE, message: 'unknown_model' });
    // An installed model (its files at their pinned size) can be chosen; the setting holds it.
    const canary = STT_MODELS.find((m) => m.id === 'canary_180m_flash')!;
    mkdirSync(modelsDir, { recursive: true });
    for (const id of Object.values(canary.files)) {
      const e = (modelsJson as Array<{ id: string; file?: string; sizeBytes?: number }>).find((p) => p.id === id)!;
      const fd = openSync(join(modelsDir, e.file!), 'w');
      ftruncateSync(fd, e.sizeBytes!);
      closeSync(fd);
    }
    expect((await b.call('models.stt.choose', { use: 'dictation', id: 'canary_180m_flash' })).result).toEqual({ ok: true });
    expect((await b.call('settings.get', { key: STT_CHOICE_KEYS.dictation })).result).toEqual({ value: 'canary_180m_flash' });
    expect((await b.call('models.stt.list')).result.chosen.dictation).toBe('canary_180m_flash');
    // Deleting it drops the choice.
    expect((await b.call('models.stt.delete', { id: 'canary_180m_flash' })).result).toEqual({ ok: true });
    expect((await b.call('settings.get', { key: STT_CHOICE_KEYS.dictation })).result).toEqual({ value: null });
  });
});
