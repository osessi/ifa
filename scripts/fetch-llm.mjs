#!/usr/bin/env node
// Télécharge les modèles locaux recommandés (scripts/llm-models.json) pour le développement et
// le banc d'essai. L'application, elle, ne télécharge que sur demande de l'utilisateur.
//
//   node scripts/fetch-llm.mjs <dossier> [--tier <palier> | --detected | --all]
//
// Source : https://huggingface.co/<repo>/resolve/<révision épinglée>/<fichier> (redirections vers
// les CDN de Hugging Face seulement), sans identifiants. Le SHA-256 est vérifié ; un fichier
// valide déjà présent n'est jamais écrasé. Par défaut : --detected.
import { createHash } from 'node:crypto';
import { createReadStream, createWriteStream, existsSync, mkdirSync, readFileSync, renameSync, rmSync } from 'node:fs';
import { totalmem } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { Readable } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const { models } = JSON.parse(readFileSync(join(here, 'llm-models.json'), 'utf8'));

function fail(message) {
  console.error(`fetch-llm: ${message}`);
  process.exit(1);
}

const args = process.argv.slice(2);
const dir = args[0];
if (!dir || dir.startsWith('-')) fail('usage: fetch-llm.mjs <dossier> [--tier <palier> | --detected | --all]');

/** Palier détecté comme `selectTier` (profil réactif) : Metal seulement en arm64 natif. */
function detectedTier() {
  const ramGb = Math.round(totalmem() / 1024 ** 3);
  if (process.platform === 'darwin' && process.arch === 'arm64') {
    return ramGb < 16 ? 'metal-s' : ramGb < 32 ? 'metal-m' : 'metal-l';
  }
  return 'cpu-s';
}

let selected;
if (args.includes('--all')) selected = models;
else {
  const flag = args.indexOf('--tier');
  const tier = flag >= 0 ? args[flag + 1] : detectedTier();
  selected = models.filter((m) => m.tier.includes(tier));
  if (selected.length === 0) fail(`palier inconnu : ${tier}`);
  console.error(`palier ${tier}`);
}

const allowed = (url) =>
  url.protocol === 'https:' &&
  !url.username &&
  !url.password &&
  !url.port &&
  (url.hostname === 'huggingface.co' || url.hostname.endsWith('.huggingface.co') || url.hostname.endsWith('.hf.co'));

async function get(url) {
  let current = new URL(url);
  for (let hop = 0; hop <= 5; hop++) {
    if (!allowed(current)) fail(`hôte refusé : ${current.host}`);
    const res = await fetch(current, { redirect: 'manual', credentials: 'omit', headers: { 'user-agent': 'ifa-dev' } });
    if (res.status < 300 || res.status >= 400) return res;
    await res.body?.cancel();
    current = new URL(res.headers.get('location') ?? fail('redirection sans destination'), current);
  }
  fail('trop de redirections');
}

async function sha256(path) {
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest('hex');
}

mkdirSync(resolve(dir), { recursive: true });
for (const m of selected) {
  const target = join(resolve(dir), m.file);
  if (existsSync(target)) {
    if ((await sha256(target)) === m.sha256) {
      console.error(`${m.file} : déjà présent et valide`);
      continue;
    }
    fail(`${target} existe mais son SHA-256 diffère : à supprimer à la main`);
  }
  const url = `https://huggingface.co/${m.repo}/resolve/${m.revision}/${m.file}`;
  console.error(`${m.file} : téléchargement (${(m.sizeBytes / 1e9).toFixed(2)} Go, ${m.license})`);
  const res = await get(url);
  if (!res.ok || !res.body) fail(`${url} : HTTP ${res.status}`);
  const part = `${target}.part`;
  const hash = createHash('sha256');
  let received = 0;
  let shown = 0;
  const body = Readable.fromWeb(res.body);
  body.on('data', (chunk) => {
    hash.update(chunk);
    received += chunk.length;
    if (received - shown > 100 * 1024 * 1024) {
      shown = received;
      console.error(`  ${Math.round((received / m.sizeBytes) * 100)} %`);
    }
  });
  await pipeline(body, createWriteStream(part));
  const digest = hash.digest('hex');
  if (received !== m.sizeBytes || digest !== m.sha256) {
    rmSync(part, { force: true });
    fail(`${m.file} : taille ou SHA-256 inattendus (${received} octets, ${digest})`);
  }
  renameSync(part, target);
  console.error(`${m.file} : vérifié (${digest})`);
}
