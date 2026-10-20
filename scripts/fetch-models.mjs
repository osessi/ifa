#!/usr/bin/env node
// Télécharge les modèles de la chaîne vocale et ONNX Runtime (scripts/models.json).
//
//   node scripts/fetch-models.mjs [<dossier>] [--runtime-only]
//
// Sans dossier : <données de l'app en développement>/models. `--runtime-only` ne récupère que
// la bibliothèque ONNX Runtime (pour l'embarquer dans le bundle). Chaque téléchargement est
// écrit dans un fichier temporaire, vérifié par SHA-256, puis renommé ; un fichier déjà valide
// n'est pas retéléchargé. Les archives ONNX Runtime sont extraites avec `tar`.
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { createReadStream, createWriteStream, existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { Readable } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import { fileURLToPath } from 'node:url';
import { hostTriple } from './host-triple.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const APP_IDENTIFIER = 'app.ifa.desktop'; // tauri.conf.json
/** Délai maximal d'un téléchargement complet (le plus gros modèle fait ~200 Mo). */
const DOWNLOAD_TIMEOUT_MS = 30 * 60 * 1000;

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

/** Télécharge `url` vers `dest` en flux, sans jamais laisser un fichier partiel sous le nom final. */
async function download(url, dest, expected) {
  const partial = `${dest}.part`;
  try {
    // Le délai couvre la connexion et tout le corps de la réponse.
    const res = await fetch(url, { redirect: 'follow', signal: AbortSignal.timeout(DOWNLOAD_TIMEOUT_MS) });
    if (!res.ok || !res.body) fail(`téléchargement impossible (${res.status}) : ${url}`);
    await pipeline(Readable.fromWeb(res.body), createWriteStream(partial));
    const actual = await sha256File(partial);
    if (actual !== expected) fail(`SHA-256 invalide pour ${url} : ${actual} ≠ ${expected}`);
    renameSync(partial, dest);
  } catch (e) {
    if (e?.name === 'TimeoutError') {
      fail(`délai dépassé (${DOWNLOAD_TIMEOUT_MS / 60000} min) pour ${url} : réseau trop lent ou coupé, relancer`);
    }
    throw e;
  } finally {
    rmSync(partial, { force: true });
  }
}

async function main() {
  const args = process.argv.slice(2);
  const runtimeOnly = args.includes('--runtime-only');
  const positional = args.filter((a) => !a.startsWith('--'));
  const unknown = args.filter((a) => a.startsWith('--') && a !== '--runtime-only');
  if (unknown.length || positional.length > 1) fail('usage : fetch-models.mjs [<dossier>] [--runtime-only]');
  const dir = resolve(positional[0] ?? defaultModelsDir());

  const arch = hostTriple().startsWith('aarch64') ? 'arm64' : 'x64';
  const entries = JSON.parse(readFileSync(join(here, 'models.json'), 'utf8')).filter((e) =>
    e.runtime ? e.arch === arch : !runtimeOnly,
  );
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

try {
  await main();
} catch (e) {
  console.error(`fetch-models: ${e instanceof FetchError ? e.message : (e?.stack ?? e)}`);
  process.exitCode = 1;
}
