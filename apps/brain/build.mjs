// Bundles the brain for the desktop app: dist/brain.mjs (ESM) plus what it loads at runtime:
//   dist/drizzle/                       SQL migrations
//   dist/node_modules/better-sqlite3/   SQLCipher addon (JS + prebuilt .node for this platform)
//   dist/node_modules/sqlite-vec*/      vector extension (+ its .dylib/.so/.dll for this platform)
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
  external: ['better-sqlite3', 'sqlite-vec'],
  define: { __IFA_BUNDLED__: 'true' },
  // Bundled CommonJS dependencies may call require(); give them one in ESM.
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

const { version } = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'));
console.error(`brain ${version} bundled in ${dist}`);
