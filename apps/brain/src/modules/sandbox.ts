import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import path from 'node:path';
import { ToolError } from '../tools/types.js';

/** System and runtime locations every sandboxed module may read. */
const SYSTEM_READS = [
  '/System',
  '/usr',
  '/bin',
  '/sbin',
  '/Library/Frameworks',
  '/opt/homebrew',
  '/usr/local',
  '/private/etc',
  '/private/var/db/timezone',
];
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
  deniedReads: string[];
  proxyPort: number | null;
}

/** Absolute, normalised, no control characters; Seatbelt matches resolved paths, so callers pass realpaths. */
function checkPath(p: string): string {
  if (!p.startsWith('/') || p.length < 2 || path.posix.normalize(p) !== p || p.endsWith('/') || /[\0-\x1f\x7f]/.test(p)) {
    throw new Error(`sandbox: path must be absolute and normalised: ${JSON.stringify(p)}`);
  }
  return p;
}

const quote = (p: string) => `"${p.replace(/[\\"]/g, (c) => '\\' + c)}"`;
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

  const writes = [moduleDir, tmpDir, ...writePaths];
  for (const g of [...readPaths, ...writes]) {
    const covered = denied.find((d) => d !== g && inside(d, g));
    if (covered) throw new Error(`sandbox: grant ${JSON.stringify(g)} contains a protected folder`);
  }
  const reads = [...SYSTEM_READS, ...runtimeReads, moduleDir, ...readPaths];
  const stats = [...new Set([...SYMLINK_STATS, ...[...reads, ...writes].flatMap(ancestors)])].sort();
  // Owner grants inside a protected folder (e.g. one project in ~/Documents) are re-allowed after the denials.
  const reGranted = readPaths.filter((g) => denied.some((d) => inside(g, d)));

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
  // Last match wins: protected folders are re-denied after every allowance.
  for (const d of denied) lines.push(`(deny file-read* ${subpath(d)})`);
  for (const g of reGranted) lines.push(`(allow file-read* ${subpath(g)})`);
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
  return spawn('/usr/bin/sandbox-exec', ['-p', o.profile, '--', cmd, ...args], { env: o.env, cwd: o.cwd });
}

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
