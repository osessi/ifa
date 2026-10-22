import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { ToolError } from '../tools/types.js';

/** System and runtime locations every sandboxed module may read. */
// Homebrew prefixes: programs and libraries only; their `var` and `etc` hold local databases and service configs.
const BREW_READS = ['/usr/local', '/opt/homebrew'].flatMap((p) => ['bin', 'lib', 'opt', 'Cellar', 'share'].map((d) => `${p}/${d}`));
const SYSTEM_READS = [
  '/System',
  '/usr/bin',
  '/usr/lib',
  '/usr/libexec',
  '/usr/sbin',
  '/usr/share',
  ...BREW_READS,
  '/bin',
  '/sbin',
  '/Library/Frameworks',
  '/private/etc',
  '/private/var/db/timezone',
];
/** Re-denied even when a runtime or owner grant covers them. */
const SYSTEM_DENIED = ['/usr/local/var', '/usr/local/etc', '/opt/homebrew/var', '/opt/homebrew/etc'];
/** Never re-granted inside a protected folder: keychains, SSH/GPG keys, browser profiles, mail and messages. */
const NEVER_GRANTED = [
  '/Library/Keychains',
  '/.ssh',
  '/.gnupg',
  '/Library/Safari',
  '/Library/Cookies',
  '/Library/Mail',
  '/Library/Messages',
  '/Library/Containers/com.apple.mail',
  '/Library/Application Support/Google/Chrome',
  '/Library/Application Support/BraveSoftware',
  '/Library/Application Support/Firefox',
  '/Library/Application Support/Microsoft Edge',
  '/Library/Application Support/Arc',
  '/Library/Application Support/Chromium',
  '/Library/Application Support/Google/Chrome Beta',
  '/Library/Application Support/Google/Chrome Canary',
  '/Library/Application Support/Vivaldi',
  '/Library/Application Support/com.operasoftware.Opera',
  // Command-line credentials are denied in the owner's home only (supervisor `HOME_DENIED`): a module's own
  // HOME keeps its `.npmrc` or `.aws`.
];

/**
 * The realpath of `p`'s nearest existing ancestor plus the rest, lower-cased (APFS is case-insensitive, and a
 * missing path keeps the case typed: `~/.ZSHENV` is `~/.zshenv` once created).
 */
function resolvedLower(p: string): string {
  let head = path.resolve(p);
  const rest: string[] = [];
  for (;;) {
    try {
      return path.join(fs.realpathSync.native(head), ...rest).toLowerCase();
    } catch {
      if (head === '/') return path.resolve(p).toLowerCase();
      rest.unshift(path.basename(head));
      head = path.dirname(head);
    }
  }
}

/**
 * A write grant Ifa refuses: anywhere but strictly inside the home folder two levels deep or more, or under a dot
 * entry, `Library` or `Applications` of the home folder. Everything else may hold a place where a written file runs
 * later (shell startup files, PATH and version-manager folders, LaunchAgents, Homebrew's Cellar, app bundles).
 */
export function writeGrantRefused(grant: string, home: string): boolean {
  const rel = path.relative(resolvedLower(home), resolvedLower(grant));
  if (rel === '' || rel.startsWith('..') || path.isAbsolute(rel)) return true;
  const parts = rel.split('/');
  if (parts.length < 2 || parts[0]!.startsWith('.') || parts[0] === 'library' || parts[0] === 'applications') return true;
  return inGitRepo(grant);
}

/** Folders and entries `gitInside` looks at before it gives up (and refuses). */
const GIT_SCAN_DEPTH = 6;
const GIT_SCAN_ENTRIES = 5000;
const hasGitEntry = (dir: string): boolean => {
  try {
    return fs.readdirSync(dir).some((n) => n.toLowerCase() === '.git');
  } catch {
    return false;
  }
};

/**
 * A `.git` entry in the grant, in a folder above it (from the realpath of its nearest existing ancestor), or below it
 * (bounded scan, `node_modules` skipped; past the bound: treated as found). Its hooks and config run on the owner's
 * git commands.
 */
function inGitRepo(grant: string): boolean {
  let head = path.resolve(grant);
  while (!fs.existsSync(head) && head !== '/') head = path.dirname(head);
  const real = fs.realpathSync.native(head);
  for (let d = real; ; d = path.dirname(d)) {
    if (hasGitEntry(d)) return true;
    if (d === '/') break;
  }
  if (head !== path.resolve(grant)) return false; // the grant does not exist yet: nothing below it
  let seen = 0;
  const queue: [string, number][] = [[real, 0]];
  while (queue.length > 0) {
    const [dir, depth] = queue.shift()!;
    let entries: fs.Dirent[];
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const e of entries) {
      if (++seen > GIT_SCAN_ENTRIES) return true;
      if (e.name.toLowerCase() === '.git') return true;
      if (e.isDirectory() && e.name !== 'node_modules') {
        if (depth + 1 > GIT_SCAN_DEPTH) return true;
        queue.push([path.join(dir, e.name), depth + 1]);
      }
    }
  }
  return false;
}

/** Whether `child` is `parent` or inside it, compared lower-cased on resolved paths (APFS is case-insensitive). */
export function insideResolved(child: string, parent: string): boolean {
  const c = resolvedLower(child);
  const p = resolvedLower(parent);
  return c === p || c.startsWith(p + '/');
}
/** Symlinks the runtimes resolve at startup (`/etc/localtime`, temp paths). */
const SYMLINK_STATS = ['/etc', '/var', '/tmp'];
// No mach-lookup service: Node runs without any (sandbox-darwin tests). Add a
// `(global-name …)` allowance only when a runtime test proves it is needed.

export interface ProfileInput {
  moduleDir: string;
  tmpDir: string;
  runtimeReads: string[];
  readPaths: string[];
  writePaths: string[];
  /** Denied for reads and writes; owner grants strictly inside one are re-allowed (both ways for write grants). */
  deniedReads: string[];
  /** Inside `moduleDir` but never written by the module (a TypeScript module's own code). */
  readOnly?: string[];
  proxyPort: number | null;
}
// Caller contract (Tasks 13/17): every path is `fs.realpathSync.native` output (canonical case, /private/var);
// the containment checks below are case-sensitive string logic.

/** Absolute, normalised, no control characters; Seatbelt matches resolved paths, so callers pass realpaths. */
function checkPath(p: string): string {
  if (!p.startsWith('/') || p.length < 2 || path.posix.normalize(p) !== p || p.endsWith('/') || /[\0-\x1f\x7f]/.test(p)) {
    throw new Error(`sandbox: path must be absolute and normalised: ${JSON.stringify(p)}`);
  }
  return p;
}

const quote = (p: string) => `"${p.replace(/[\\"]/g, (c) => '\\' + c)}"`;
/** `/Library/Keychains` → a path regex matching it at any depth, as the folder itself or anything under it. */
const neverRegex = (n: string) => `(regex #"${n.replace(/[.*+?^${}()|[\]\\"]/g, (c) => '\\' + c)}(/|$)")`;
const subpath = (p: string) => `(subpath ${quote(p)})`;
const literal = (p: string) => `(literal ${quote(p)})`;
const inside = (child: string, parent: string) => child === parent || child.startsWith(parent + '/');

function ancestors(p: string): string[] {
  const out: string[] = [];
  for (let d = path.posix.dirname(p); d !== '/'; d = path.posix.dirname(d)) out.push(d);
  return out;
}

/** Seatbelt (SBPL) profile for one third-party module process. */
export function seatbeltProfile(p: ProfileInput): string {
  const moduleDir = checkPath(p.moduleDir);
  const tmpDir = checkPath(p.tmpDir);
  const runtimeReads = p.runtimeReads.map(checkPath);
  const readPaths = p.readPaths.map(checkPath);
  const writePaths = p.writePaths.map(checkPath);
  const denied = p.deniedReads.map(checkPath);
  if (p.proxyPort !== null && !(Number.isInteger(p.proxyPort) && p.proxyPort > 0 && p.proxyPort < 65536)) {
    throw new Error('sandbox: invalid proxy port');
  }

  for (const g of [moduleDir, tmpDir]) {
    if (denied.some((d) => inside(d, g) || inside(g, d))) throw new Error(`sandbox: ${JSON.stringify(g)} overlaps a protected folder`);
  }
  for (const g of [...readPaths, ...writePaths]) {
    if (denied.some((d) => inside(d, g))) throw new Error(`sandbox: grant ${JSON.stringify(g)} contains or is a protected folder`);
    const nested = denied.some((d) => inside(g, d));
    if (nested && NEVER_GRANTED.some((n) => g.includes(n + '/') || g.endsWith(n))) {
      throw new Error(`sandbox: grant ${JSON.stringify(g)} can never be granted`);
    }
  }
  const writes = [moduleDir, tmpDir, ...writePaths];
  const reads = [...SYSTEM_READS, ...runtimeReads, moduleDir, ...readPaths];
  const stats = [...new Set([...SYMLINK_STATS, ...[...reads, ...writes].flatMap(ancestors)])].sort();
  // Owner grants inside a protected folder (e.g. one project in ~/Documents) are re-allowed after the denials;
  // a write grant there is readable too (no write-only half-grant).
  const nestedIn = (g: string) => denied.some((d) => inside(g, d));
  const reGrantedReads = [...new Set([...readPaths, ...writePaths].filter(nestedIn))];
  const reGrantedWrites = writePaths.filter(nestedIn);

  const lines = [
    '(version 1)',
    '(deny default)',
    '(allow process-exec)',
    '(allow process-fork)',
    '(allow sysctl-read)',
    `(allow file-read-metadata ${stats.map(literal).join(' ')})`,
    `(allow file-read* ${literal('/')} ${reads.map(subpath).join(' ')} ${literal('/dev/null')} ${literal('/dev/urandom')})`,
    `(allow file-write* ${writes.map(subpath).join(' ')} ${literal('/dev/null')})`,
  ];
  if (p.proxyPort !== null) lines.push(`(allow network-outbound (remote ip "localhost:${p.proxyPort}"))`);
  // Last match wins: protected folders are re-denied after every allowance, for writes too (a move out is a read).
  for (const d of SYSTEM_DENIED) lines.push(`(deny file-read* ${subpath(d)})`);
  for (const d of denied) lines.push(`(deny file-read* ${subpath(d)})`, `(deny file-write* ${subpath(d)})`);
  for (const g of reGrantedReads) lines.push(`(allow file-read* ${subpath(g)})`);
  for (const g of reGrantedWrites) lines.push(`(allow file-write* ${subpath(g)})`);
  // Keys, browser profiles, mail and messages stay denied even under a broader owner grant (e.g. ~/Library/Application Support).
  for (const n of NEVER_GRANTED) lines.push(`(deny file-read* file-write* ${neverRegex(n)})`);
  // Files that run code on the owner's next git command or shell `cd`, in any repository under a write grant.
  // Case-insensitive by hand (APFS): no `.git` (hooks, config, info/attributes, or the folder replaced), `.envrc` or `.husky`.
  lines.push('(deny file-write* (regex #"/\\.[gG][iI][tT](/|$)") (regex #"/\\.([eE][nN][vV][rR][cC]|[hH][uU][sS][kK][yY])(/|$)"))');
  // A bare repository needs HEAD (or packed-refs), objects/ and refs/: none of them anywhere the module writes (its
  // own folders too: a link could point at one), so git never discovers one the module made.
  const bareGit = '(regex #"/([hH][eE][aA][dD]|[pP][aA][cC][kK][eE][dD]-[rR][eE][fF][sS])$") (regex #"/([oO][bB][jJ][eE][cC][tT][sS]|[rR][eE][fF][sS])(/|$)")';
  for (const g of writes) lines.push(`(deny file-write* (require-all ${subpath(g)} (require-any ${bareGit})))`);
  // No link made or moved into an owner grant: the owner's tools would follow it out of the folder they expect.
  for (const g of writePaths) lines.push(`(deny file-write-create (require-all ${subpath(g)} (vnode-type SYMLINK)))`);
  // Last: the module cannot rewrite, move or replace its own code.
  for (const r of (p.readOnly ?? []).map(checkPath)) lines.push(`(deny file-write* ${subpath(r)})`);
  return lines.join('\n') + '\n';
}

/** Runs `cmd` under the profile with exactly `o.env` (never the brain's environment). */
export function sandboxedSpawn(
  cmd: string,
  args: string[],
  o: { profile: string; env: Record<string, string>; cwd: string },
): ChildProcessWithoutNullStreams {
  if (process.platform !== 'darwin') {
    throw new ToolError('unsupported', 'Les modules locaux ne sont pas encore pris en charge sur ce système.');
  }
  // Its own process group: stopping the module stops everything it started.
  return spawn('/usr/bin/sandbox-exec', ['-p', o.profile, '--', cmd, ...args], { env: o.env, cwd: o.cwd, detached: true });
}

const RESERVED_ENV = new Set(['PATH', 'HOME', 'TMPDIR', 'HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY', 'NO_PROXY']);

/** Environment built from scratch for a module process. */
export function moduleEnv(o: {
  moduleDir: string;
  tmpDir: string;
  proxy: { port: number; token: string } | null;
  declared: Record<string, string>;
  secrets: Record<string, string>;
}): Record<string, string> {
  const clash = Object.keys(o.declared).find((k) => Object.hasOwn(o.secrets, k));
  if (clash) throw new Error(`sandbox: variable ${clash} is both declared and a secret`);
  const reserved = [...Object.keys(o.declared), ...Object.keys(o.secrets)].find((k) => RESERVED_ENV.has(k.toUpperCase()));
  if (reserved) throw new Error(`sandbox: variable ${reserved} is set by Ifa`);
  const env: Record<string, string> = {
    PATH: '/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin',
    HOME: path.join(o.moduleDir, 'home'),
    TMPDIR: o.tmpDir,
    LANG: 'en_US.UTF-8',
  };
  if (o.proxy) {
    const url = `http://ifa:${o.proxy.token}@127.0.0.1:${o.proxy.port}`;
    // Lower-case copies too: curl reads only `http_proxy` for plain http.
    for (const k of ['HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY']) env[k] = env[k.toLowerCase()] = url;
    env.NO_PROXY = env.no_proxy = '';
  }
  return { ...env, ...o.declared, ...o.secrets };
}
