// Bundles the brain for the desktop app: dist/brain.mjs (ESM), dist/llm-worker.mjs (local model
// process), dist/module-host.mjs (TypeScript-module host), dist/extract-worker.mjs (dropped-file parsing thread)
// plus what they load at runtime:
//   dist/drizzle/                       SQL migrations
//   dist/node_modules/better-sqlite3/   SQLCipher addon (JS + prebuilt .node for this platform)
//   dist/node_modules/sqlite-vec*/      vector extension (+ its .dylib/.so/.dll for this platform)
//   dist/node_modules/node-llama-cpp/   local model runtime, its dependencies and the prebuilt
//                                       llama.cpp binary of this platform (never compiled here)
// Native parts target the rustc host triple (not process.arch, which lies under Rosetta), like the Node sidecar.
import { build } from 'esbuild';
import { cpSync, existsSync, mkdirSync, readFileSync, realpathSync, rmSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { hostTriple, nodeTarget } from '../../scripts/host-triple.mjs';

const root = dirname(fileURLToPath(import.meta.url));
const dist = join(root, 'dist');
const modules = join(dist, 'node_modules');
const { platform, arch } = nodeTarget(hostTriple());

/** Real directory of an installed package, found like Node does from `from` (pnpm symlinks resolved). */
function pkgDir(name, from = root) {
  for (let dir = from; ; dir = dirname(dir)) {
    const candidate = join(dir, 'node_modules', name);
    if (basename(dir) !== 'node_modules' && existsSync(join(candidate, 'package.json'))) return realpathSync(candidate);
    if (dirname(dir) === dir) throw new Error(`package ${name} not found from ${from}`);
  }
}

rmSync(dist, { recursive: true, force: true });
mkdirSync(modules, { recursive: true });

await build({
  entryPoints: [join(root, 'src/main.ts')],
  outfile: join(dist, 'brain.mjs'),
  bundle: true,
  platform: 'node',
  format: 'esm',
  target: 'node22',
  external: ['better-sqlite3', 'sqlite-vec', 'node-llama-cpp'],
  define: { __IFA_BUNDLED__: 'true' },
  // Bundled CommonJS dependencies may call require(); give them one in ESM.
  banner: { js: "import { createRequire as __ifaCreateRequire } from 'node:module'; const require = __ifaCreateRequire(import.meta.url);" },
  logLevel: 'warning',
});

// Processus du modèle local (lancé par le cerveau, environnement vide) : seul à charger llama.cpp.
await build({
  entryPoints: [join(root, 'src/models/local/worker.ts')],
  outfile: join(dist, 'llm-worker.mjs'),
  bundle: true,
  platform: 'node',
  format: 'esm',
  target: 'node22',
  external: ['node-llama-cpp'],
  logLevel: 'warning',
});

// Host of TypeScript-function modules (started by the supervisor inside a module's sandbox).
await build({
  entryPoints: [join(root, 'src/modules/host.ts')],
  outfile: join(dist, 'module-host.mjs'),
  bundle: true,
  platform: 'node',
  format: 'esm',
  target: 'node22',
  banner: { js: "import { createRequire as __ifaCreateRequire } from 'node:module'; const require = __ifaCreateRequire(import.meta.url);" },
  logLevel: 'warning',
});

// Worker thread of dropped-file extraction (PDF, DOCX): bounded heap and time, apart from the brain's event loop.
await build({
  entryPoints: [join(root, 'src/files/extractWorker.ts')],
  outfile: join(dist, 'extract-worker.mjs'),
  bundle: true,
  platform: 'node',
  format: 'esm',
  target: 'node22',
  banner: { js: "import { createRequire as __ifaCreateRequire } from 'node:module'; const require = __ifaCreateRequire(import.meta.url);" },
  logLevel: 'warning',
});

cpSync(join(root, 'drizzle'), join(dist, 'drizzle'), { recursive: true });

// better-sqlite3 (alias of better-sqlite3-multiple-ciphers): JS sources + the N-API prebuild for this platform.
const sqlite = pkgDir('better-sqlite3');
const sqliteOut = join(modules, 'better-sqlite3');
const prebuild = `${platform}-${arch}.node`;
if (!existsSync(join(sqlite, 'prebuilds', prebuild))) throw new Error(`no better-sqlite3 prebuild for ${prebuild}`);
mkdirSync(join(sqliteOut, 'prebuilds'), { recursive: true });
for (const f of ['package.json', 'lib', 'LICENSE']) cpSync(join(sqlite, f), join(sqliteOut, f), { recursive: true });
cpSync(join(sqlite, 'prebuilds', prebuild), join(sqliteOut, 'prebuilds', prebuild));

// sqlite-vec + its platform package (resolved by sqlite-vec through import.meta.resolve).
const vec = pkgDir('sqlite-vec');
const vecPlatform = `sqlite-vec-${platform === 'win32' ? 'windows' : platform}-${arch}`;
cpSync(vec, join(modules, 'sqlite-vec'), { recursive: true });
cpSync(pkgDir(vecPlatform, vec), join(modules, vecPlatform), { recursive: true });

// node-llama-cpp: loaded at runtime from its package (it locates its binaries relative to it).
// Copied with its production dependencies, laid out like npm (nested when two versions clash),
// plus the prebuilt binary package of this platform only. Its llama.cpp sources (git bundle) are
// left out: the app never builds llama.cpp.
const LLAMA_BINARIES = {
  'darwin-arm64': '@node-llama-cpp/mac-arm64-metal',
  'darwin-x64': '@node-llama-cpp/mac-x64',
  'linux-x64': '@node-llama-cpp/linux-x64',
  'linux-arm64': '@node-llama-cpp/linux-arm64',
  'win32-x64': '@node-llama-cpp/win-x64',
  'win32-arm64': '@node-llama-cpp/win-arm64',
};
const llamaBinary = LLAMA_BINARIES[`${platform}-${arch}`];
if (!llamaBinary) throw new Error(`no node-llama-cpp binary for ${platform}-${arch}`);

const readPkg = (dir) => JSON.parse(readFileSync(join(dir, 'package.json'), 'utf8'));
const skip = (src) => !/[\\/]llama[\\/]gitRelease\.bundle$/.test(src);

/** Copies `name` (resolved from `fromReal`) where Node will find it from `destParent`, then its dependencies. */
function copyTree(name, fromReal, destParent, extra = []) {
  const real = pkgDir(name, fromReal);
  const { version, dependencies = {} } = readPkg(real);
  // Where Node would look from destParent: its own node_modules, then each ancestor up to dist.
  for (let dir = destParent; dir.startsWith(dist); dir = dirname(dir)) {
    const candidate = basename(dir) === 'node_modules' ? null : join(dir, 'node_modules', name);
    if (candidate && existsSync(join(candidate, 'package.json'))) {
      if (readPkg(candidate).version === version) return;
      // Another version is visible from here: nest this one under the dependent.
      return place(join(destParent, 'node_modules', name));
    }
    if (dir === dist) break;
  }
  return place(join(modules, name));

  function place(dest) {
    cpSync(real, dest, { recursive: true, dereference: true, filter: skip });
    for (const dep of [...Object.keys(dependencies), ...extra]) copyTree(dep, real, dest);
  }
}
copyTree('node-llama-cpp', root, dist, [llamaBinary]);

const { version } = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'));
console.error(`brain ${version} bundled in ${dist}`);
