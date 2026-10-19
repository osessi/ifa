#!/usr/bin/env node
// Télécharge le binaire Node officiel utilisé comme sidecar par l'app de bureau.
//
//   node scripts/fetch-node.mjs <triple-rust | host> [--version vX.Y.Z]
//
// `host` prend le triple de la machine (`rustc -vV`).
// Écrit apps/desktop/src-tauri/binaries/node-<triple>[.exe] (nom attendu par `externalBin`).
// La version par défaut est celle du Node qui exécute ce script : les addons natifs du cerveau
// sont installés avec ce Node, le sidecar doit donc être le même. Son numéro majeur doit
// correspondre à `.nvmrc`. L'archive est vérifiée avec SHASUMS256.txt avant extraction.
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const repo = join(dirname(fileURLToPath(import.meta.url)), '..');
const outDir = join(repo, 'apps/desktop/src-tauri/binaries');

/** Triple Rust → plate-forme des archives nodejs.org. */
const PLATFORMS = {
  'x86_64-apple-darwin': { dist: 'darwin-x64', ext: 'tar.gz' },
  'aarch64-apple-darwin': { dist: 'darwin-arm64', ext: 'tar.gz' },
  'x86_64-unknown-linux-gnu': { dist: 'linux-x64', ext: 'tar.gz' },
  'aarch64-unknown-linux-gnu': { dist: 'linux-arm64', ext: 'tar.gz' },
  'x86_64-pc-windows-msvc': { dist: 'win-x64', ext: 'zip' },
  'aarch64-pc-windows-msvc': { dist: 'win-arm64', ext: 'zip' },
};

function fail(message) {
  console.error(`fetch-node: ${message}`);
  process.exit(1);
}

const args = process.argv.slice(2);
const hostTriple = () =>
  execFileSync('rustc', ['-vV'], { encoding: 'utf8' }).match(/^host: (\S+)$/m)?.[1] ?? fail('triple hôte introuvable (rustc -vV)');
const triple = args[0] === 'host' ? hostTriple() : args[0];
if (!triple || triple.startsWith('-')) fail(`usage: fetch-node.mjs <triple | host> [--version vX.Y.Z]`);
const platform = PLATFORMS[triple];
if (!platform) fail(`triple non pris en charge : ${triple} (connus : ${Object.keys(PLATFORMS).join(', ')})`);

const versionFlag = args.indexOf('--version');
const version = versionFlag >= 0 ? args[versionFlag + 1] : process.version;
if (!/^v\d+\.\d+\.\d+$/.test(version ?? '')) fail(`version invalide : ${version}`);

const wantedMajor = readFileSync(join(repo, '.nvmrc'), 'utf8').trim().replace(/^v/, '').split('.')[0];
if (version.slice(1).split('.')[0] !== wantedMajor) {
  fail(`Node ${version} ne correspond pas à .nvmrc (${wantedMajor}) ; lancez ce script avec le Node du projet`);
}

const isWindows = platform.dist.startsWith('win');
const target = join(outDir, `node-${triple}${isWindows ? '.exe' : ''}`);
const marker = `${target}.source`;
const base = `node-${version}-${platform.dist}`;
const archiveName = `${base}.${platform.ext}`;
const distUrl = `https://nodejs.org/dist/${version}`;

async function download(url) {
  const res = await fetch(url);
  if (!res.ok) fail(`téléchargement impossible (${res.status}) : ${url}`);
  return Buffer.from(await res.arrayBuffer());
}

const shasums = (await download(`${distUrl}/SHASUMS256.txt`)).toString('utf8');
const expected = shasums
  .split('\n')
  .map((line) => line.trim().split(/\s+/))
  .find(([, name]) => name === archiveName)?.[0];
if (!expected) fail(`${archiveName} absent de SHASUMS256.txt`);

const source = `${archiveName} ${expected}\n`;
if (existsSync(target) && existsSync(marker) && readFileSync(marker, 'utf8') === source) {
  console.error(`fetch-node: ${target} est déjà à jour (${version})`);
  process.exit(0);
}

console.error(`fetch-node: téléchargement de ${archiveName}`);
const archive = await download(`${distUrl}/${archiveName}`);
const actual = createHash('sha256').update(archive).digest('hex');
if (actual !== expected) fail(`empreinte SHA-256 invalide pour ${archiveName} : ${actual} ≠ ${expected}`);

const work = mkdtempSync(join(tmpdir(), 'ifa-fetch-node-'));
try {
  const archivePath = join(work, archiveName);
  writeFileSync(archivePath, archive);
  const member = isWindows ? `${base}/node.exe` : `${base}/bin/node`;
  // bsdtar (macOS, Windows 10+) et GNU tar lisent .tar.gz ; bsdtar lit aussi .zip.
  execFileSync('tar', ['-xf', archivePath, '-C', work, member], { stdio: 'inherit' });
  mkdirSync(outDir, { recursive: true });
  copyFileSync(join(work, member), target);
  chmodSync(target, 0o755);
  writeFileSync(marker, source);
} finally {
  rmSync(work, { recursive: true, force: true });
}
console.error(`fetch-node: ${target} (${version}, sha256 ${expected})`);
