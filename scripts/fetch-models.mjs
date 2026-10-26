#!/usr/bin/env node
// Downloads the voice pipeline models, ONNX Runtime and, on request, the agent's recommended
// local models or the memory's embedding models (scripts/models.json, `group: "llm"` and
// `group: "embedding"` entries).
//
//   node scripts/fetch-models.mjs [<dossier>] [--runtime-only]
//   node scripts/fetch-models.mjs [<dir>] --llm <tier|detected|all>
//   node scripts/fetch-models.mjs [<dir>] --embedding <tier|detected|all>
//   node scripts/fetch-models.mjs [<dir>] --sherpa-libs
//
// Without a folder: <dev app data>/models (and its `llm/` or `embedding/` subfolder).
// `--runtime-only` fetches only the ONNX Runtime library (to embed it in the bundle). `--llm`
// fetches only the tier's GGUF files (`detected`: this machine's tier) from Hugging Face at the
// pinned revision (redirects to its CDNs only, no credentials); the app itself downloads only
// when the user asks. Each download is written to a temporary file, checked by SHA-256, then
// renamed; a file that is already valid is not downloaded again. ONNX Runtime archives are
// extracted with `tar`. `--sherpa-libs` fetches and extracts this host's pinned sherpa-onnx static
// library archive (`group: "sherpa"`) for the build. Without a folder it goes to
// <cargo target dir>/sherpa-onnx-prebuilt, which sherpa-onnx-sys reuses as is; with a folder (or a
// target folder not named `target`), point SHERPA_ONNX_LIB_DIR at the printed path.
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { createReadStream, createWriteStream, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { homedir, totalmem } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { Readable, Transform } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { isAllowedHfHost } from './hf-hosts.mjs';
import { hostTriple } from './host-triple.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const APP_IDENTIFIER = 'app.ifa.desktop'; // tauri.conf.json
/** Written next to the extracted sherpa-onnx libraries: the SHA-256 of the archive they came from. */
const SHERPA_STAMP = 'IFA_PINNED_SHA256';
/** Maximum time for a full download (the largest voice model is ~200 MB). */
const DOWNLOAD_TIMEOUT_MS = 30 * 60 * 1000;
/** Maximum time for a GGUF (up to ~5 GB). */
const LLM_TIMEOUT_MS = 6 * 60 * 60 * 1000;

/** Erreur attendue : message affiché tel quel, sans pile. */
class FetchError extends Error {}

function fail(message) {
  throw new FetchError(message);
}

function defaultModelsDir() {
  const home = homedir();
  const data =
    process.platform === 'darwin'
      ? join(home, 'Library', 'Application Support')
      : process.platform === 'win32'
        ? (process.env.APPDATA ?? join(home, 'AppData', 'Roaming'))
        : (process.env.XDG_DATA_HOME ?? join(home, '.local', 'share'));
  return join(data, APP_IDENTIFIER, 'models');
}

function sha256File(path) {
  return new Promise((ok, ko) => {
    const hash = createHash('sha256');
    createReadStream(path).on('data', (c) => hash.update(c)).on('error', ko).on('end', () => ok(hash.digest('hex')));
  });
}

/** Hugging Face request: every redirect must stay on a Hugging Face host. */
async function hfFetch(url, signal, fetchImpl) {
  let current = new URL(url);
  for (let hop = 0; hop <= 5; hop++) {
    if (!isAllowedHfHost(current)) fail(`hôte refusé : ${current.host}`);
    const res = await fetchImpl(current, { redirect: 'manual', credentials: 'omit', headers: { 'user-agent': 'ifa-dev' }, signal });
    if (res.status < 300 || res.status >= 400) return res;
    await res.body?.cancel();
    current = new URL(res.headers.get('location') ?? fail('redirection sans destination'), current);
  }
  fail('trop de redirections');
}

/** Passes bytes through, failing once more than `max` bytes have gone by. */
function byteLimit(max, url) {
  let received = 0;
  return new Transform({
    transform(chunk, _enc, done) {
      received += chunk.length;
      if (received > max) done(new FetchError(`taille dépassée pour ${url} : plus de ${max} octets attendus`));
      else done(null, chunk);
    },
  });
}

/**
 * Télécharge `url` vers `dest` en flux, sans jamais laisser un fichier partiel sous le nom final.
 * `sizeBytes` (when known): the download stops as soon as more bytes arrive.
 */
export async function download(url, dest, expected, { hf = false, sizeBytes, fetchImpl = fetch, timeoutMs } = {}) {
  const partial = `${dest}.part`;
  const limitMs = timeoutMs ?? (hf ? LLM_TIMEOUT_MS : DOWNLOAD_TIMEOUT_MS);
  try {
    // Le délai couvre la connexion et tout le corps de la réponse.
    const signal = AbortSignal.timeout(limitMs);
    const res = hf ? await hfFetch(url, signal, fetchImpl) : await fetchImpl(url, { redirect: 'follow', signal });
    if (!res.ok || !res.body) fail(`téléchargement impossible (${res.status}) : ${url}`);
    const stages = [Readable.fromWeb(res.body)];
    if (typeof sizeBytes === 'number') stages.push(byteLimit(sizeBytes, url));
    await pipeline(...stages, createWriteStream(partial));
    const actual = await sha256File(partial);
    if (actual !== expected) fail(`SHA-256 invalide pour ${url} : ${actual} ≠ ${expected}`);
    renameSync(partial, dest);
  } catch (e) {
    if (e?.name === 'TimeoutError') {
      fail(`délai dépassé (${formatDuration(limitMs)}) pour ${url} : réseau trop lent ou coupé, relancer`);
    }
    throw e;
  } finally {
    rmSync(partial, { force: true });
  }
}

/** `limitMs` as shown in the timeout message. */
function formatDuration(limitMs) {
  if (limitMs >= 60_000) return `${Math.round(limitMs / 60_000)} min`;
  return limitMs >= 1000 ? `${Math.round(limitMs / 1000)} s` : `${limitMs} ms`;
}

const USAGE = 'usage : fetch-models.mjs [<dossier>] [--runtime-only | --llm <palier|detected|all> | --embedding <palier|detected|all> | --sherpa-libs]';
/** Flags fetching one GGUF group (`--llm` → `llm`). */
const GROUP_FLAGS = ['--llm', '--embedding'];

/** Tier detected as `selectTier` does (reactive profile): Metal only on native arm64. */
function detectedTier() {
  const ramGb = Math.round(totalmem() / 1024 ** 3);
  if (process.platform === 'darwin' && process.arch === 'arm64') {
    return ramGb < 16 ? 'metal-s' : ramGb < 32 ? 'metal-m' : 'metal-l';
  }
  return 'cpu-s';
}

/** The `group` GGUF files for `tier` (Hugging Face at the pinned revision). */
async function fetchGroup(dir, group, tier, all) {
  const models = all.filter((e) => e.group === group);
  const wanted = tier === 'all' ? models : models.filter((m) => m.tier.includes(tier === 'detected' ? detectedTier() : tier));
  if (wanted.length === 0) fail(`palier inconnu : ${tier}`);
  mkdirSync(dir, { recursive: true });
  for (const m of wanted) {
    const target = join(dir, m.file);
    if (existsSync(target)) {
      if ((await sha256File(target)) === m.sha256) {
        console.error(`fetch-models: ${m.file} déjà à jour`);
        continue;
      }
      fail(`${target} existe mais son SHA-256 diffère : à supprimer à la main`);
    }
    console.error(`fetch-models: téléchargement de ${m.id} (${(m.sizeBytes / 1e9).toFixed(2)} Go, ${m.license})`);
    await download(`https://huggingface.co/${m.repo}/resolve/${m.revision}/${m.file}`, target, m.sha256, {
      hf: true,
      sizeBytes: m.sizeBytes,
    });
  }
  console.error(`fetch-models: terminé, fichiers dans ${dir}`);
}

/**
 * This host's pinned sherpa-onnx build archive, checked by SHA-256 and extracted by us into
 * <dir>/<stem>/ with a stamp naming the archive's hash: SHERPA_ONNX_LIB_DIR=<dir>/<stem>/lib means
 * sherpa-onnx-sys never downloads anything (ifa-voice's build script checks the stamp).
 */
/** The workspace's target folder as cargo resolves it (`CARGO_TARGET_DIR`, `build.target-dir`). */
function cargoTargetDir() {
  const out = execFileSync('cargo', ['metadata', '--no-deps', '--format-version', '1'], { cwd: join(here, '..'), encoding: 'utf8', maxBuffer: 64 << 20 });
  return JSON.parse(out).target_directory;
}

async function fetchSherpaLibs(dir, all) {
  const arch = process.platform === 'win32' ? 'win-x64' : hostTriple().startsWith('aarch64') ? 'arm64' : 'x64';
  const entry = all.find((e) => e.group === 'sherpa' && e.arch === arch) ?? fail(`pas d'archive sherpa-onnx pour ${arch}`);
  mkdirSync(dir, { recursive: true });
  const target = join(dir, entry.file);
  if (existsSync(target) && (await sha256File(target)) === entry.sha256) {
    console.error(`fetch-models: ${entry.file} déjà à jour`);
  } else {
    console.error(`fetch-models: téléchargement de ${entry.id} (${entry.license})`);
    await download(entry.url, target, entry.sha256, { sizeBytes: entry.sizeBytes });
  }
  const stem = entry.file.replace(/\.tar\.bz2$/, '');
  const extracted = join(dir, stem);
  const stamp = join(extracted, SHERPA_STAMP);
  if (!existsSync(stamp) || readFileSync(stamp, 'utf8').trim() !== entry.sha256) {
    rmSync(extracted, { recursive: true, force: true });
    const work = mkdtempSync(join(dir, '.ifa-fetch-models-'));
    try {
      // Relative paths: Windows' tar reads "C:" as a remote host.
      execFileSync('tar', ['-xjf', join('..', entry.file)], { cwd: work, stdio: 'inherit' });
      writeFileSync(join(work, stem, SHERPA_STAMP), `${entry.sha256}\n`);
      renameSync(join(work, stem), extracted);
    } finally {
      rmSync(work, { recursive: true, force: true });
    }
  }
  console.error(`fetch-models: terminé, SHERPA_ONNX_LIB_DIR=${join(extracted, 'lib')}`);
}

async function main() {
  const args = process.argv.slice(2);
  if (args.includes('--sherpa-libs')) {
    const positional = args.filter((a) => !a.startsWith('--'));
    if (args.length !== positional.length + 1 || positional.length > 1) fail(USAGE);
    return fetchSherpaLibs(positional[0] ? resolve(positional[0]) : join(cargoTargetDir(), 'sherpa-onnx-prebuilt'), JSON.parse(readFileSync(join(here, 'models.json'), 'utf8')));
  }
  const runtimeOnly = args.includes('--runtime-only');
  const groupAt = args.findIndex((a) => GROUP_FLAGS.includes(a));
  const group = groupAt >= 0 ? args[groupAt].slice(2) : undefined;
  const tier = groupAt >= 0 ? args[groupAt + 1] : undefined;
  if (groupAt >= 0 && (!tier || tier.startsWith('--'))) fail(USAGE);
  const rest = groupAt < 0 ? args : args.filter((_, i) => i !== groupAt && i !== groupAt + 1);
  const positional = rest.filter((a) => !a.startsWith('--'));
  const unknown = rest.filter((a) => a.startsWith('--') && a !== '--runtime-only');
  if (unknown.length || positional.length > 1 || (runtimeOnly && group)) fail(USAGE);
  const all = JSON.parse(readFileSync(join(here, 'models.json'), 'utf8'));
  if (group) return fetchGroup(resolve(positional[0] ?? join(defaultModelsDir(), group)), group, tier, all);
  const dir = resolve(positional[0] ?? defaultModelsDir());

  const arch = hostTriple().startsWith('aarch64') ? 'arm64' : 'x64';
  const entries = all.filter((e) => !e.group && (e.runtime ? e.arch === arch : !runtimeOnly));
  if (!entries.some((e) => e.runtime)) fail(`pas d'ONNX Runtime pour l'architecture ${arch}`);

  mkdirSync(dir, { recursive: true });
  for (const entry of entries) {
    const target = join(dir, entry.file);
    const wanted = entry.fileSha256 ?? entry.sha256;
    if (existsSync(target) && (await sha256File(target)) === wanted) {
      console.error(`fetch-models: ${entry.file} déjà à jour`);
      continue;
    }
    console.error(`fetch-models: téléchargement de ${entry.id} (${entry.license})`);
    if (!entry.extract) {
      await download(entry.url, target, entry.sha256);
      continue;
    }
    // Dans le dossier cible : le renommage final reste sur le même volume (pas d'EXDEV).
    const work = mkdtempSync(join(dir, '.ifa-fetch-models-'));
    try {
      const archive = join(work, 'archive.tgz');
      await download(entry.url, archive, entry.sha256);
      execFileSync('tar', ['-xzf', archive, '-C', work, entry.extract], { stdio: 'inherit' });
      const extracted = join(work, entry.extract);
      if ((await sha256File(extracted)) !== wanted) fail(`SHA-256 invalide pour ${entry.extract}`);
      renameSync(extracted, target);
    } finally {
      rmSync(work, { recursive: true, force: true });
    }
  }
  console.error(`fetch-models: terminé, fichiers dans ${dir}`);
}

// Run as a script only (tests import `download`).
if (process.argv[1] && import.meta.url === pathToFileURL(realpathSync(resolve(process.argv[1]))).href) {
  try {
    await main();
  } catch (e) {
    console.error(`fetch-models: ${e instanceof FetchError ? e.message : (e?.stack ?? e)}`);
    process.exitCode = 1;
  }
}
