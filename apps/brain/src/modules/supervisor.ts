import { randomBytes } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { registerSecret } from '../log/redact.js';
import { currentOs, pathKey, type Os } from '../platform.js';
import type { SecretStore } from '../secrets/store.js';
import { ToolError } from '../tools/types.js';
import { checkPins } from './install.js';
import type { ModuleManifest } from './manifest.js';
import { McpAuthError, McpConnection, type CloseReason, type HttpAuth, type HttpDeps, type RemoteTool, type StdioDeps } from './mcp.js';
import type { EgressProxy, HostRule } from './proxy.js';
import { insideResolved, moduleEnv, seatbeltProfile, writeGrantRefused } from './sandbox.js';
import type { GrantMark } from './manifest.js';

/** Port through which the supervisor reads a module's secrets (Task 13 consumes it). */
export interface ModuleSecrets {
  get(slug: string, name: string): Promise<string | null>;
}

/**
 * `ModuleSecrets` on the vault, through the core (values registered for log redaction). Only
 * unbound (local-module) secrets: an origin-bound secret goes nowhere but `moduleHttpAuth`'s header.
 */
export function moduleSecrets(store: SecretStore): ModuleSecrets {
  return {
    get: async (slug, name) => {
      const entry = await store.getModule(slug, name);
      return entry.origin === null ? entry.value : null;
    },
  };
}

/**
 * The secrets of a stdio module, for its environment only (`moduleEnv`'s `secrets`), fetched at
 * spawn time. Absent ones are left out: the module reports what it misses.
 */
export async function moduleSecretEnv(
  secrets: ModuleSecrets,
  slug: string,
  names: readonly string[],
): Promise<Record<string, string>> {
  const env: Record<string, string> = {};
  for (const name of names) {
    const value = await secrets.get(slug, name);
    if (value === null) continue;
    registerSecret(value); // already done by the vault port; kept for any other port
    env[name] = value;
  }
  return env;
}

/**
 * The one header of an HTTP module (`McpConnection.http`'s `auth`), asked again on each call.
 * Sent only when the configured URL's origin is the origin the core bound the secret to;
 * otherwise (or no secret) `null`.
 */
export function moduleHttpAuth(
  store: SecretStore,
  slug: string,
  auth: { header: 'Authorization' | 'X-Api-Key'; name: string; scheme: 'Bearer' | null },
  url: string,
): () => Promise<{ name: string; value: string } | null> {
  const origin = new URL(url).origin;
  return async () => {
    const entry = await store.getModule(slug, auth.name);
    if (entry.value === null || entry.origin !== origin) return null;
    return { name: auth.header, value: auth.scheme ? `${auth.scheme} ${entry.value}` : entry.value };
  };
}

/**
 * The `Authorization: Bearer` header of an OAuth module (`McpConnection.http`'s `auth`, with
 * `authKind: 'oauth'`): a fresh access token from the core on each call, sent only when the
 * configured URL's origin is the one the core bound it to. No token (never signed in, or the
 * core's refresh failed): `null`, and the server's 401 marks the module `needs_sign_in`.
 */
export function moduleOAuthAuth(store: SecretStore, slug: string, url: string): HttpAuth {
  const origin = new URL(url).origin;
  return async () => {
    const entry = await store.getModuleOAuth(slug);
    if (entry.value === null || entry.origin !== origin) return null;
    return { name: 'Authorization', value: `Bearer ${entry.value}` };
  };
}

export const MODULE_IDLE_STOP_MS = 300_000;
const MAX_LIVE = 4;
const BACKOFF_MS = [1_000, 5_000, 30_000];
const CRASH_WINDOW_MS = 10 * 60_000;
const MAX_CRASHES = 3;

export type ModuleStatus = 'ok' | 'needs_approval' | 'needs_sign_in' | 'failed';

/** How to start a local server (an MCP command, or Ifa's TS module host). No secret values. */
export interface StdioLaunch {
  command: string;
  args: string[];
  /** Declared, non-secret variables. */
  env: Record<string, string>;
  /** Names of the vault secrets put in the environment. */
  secrets: string[];
  network: 'none' | HostRule;
  /** Owner grants, canonical real paths. */
  readPaths: string[];
  writePaths: string[];
  /** A TypeScript module: its code is `<module folder>/code`, readable and never writable by the module. */
  code?: true;
  /** The grants as checked on the owner's click (`markGrants`); a start compares them (absent: a probe). */
  grantMarks?: GrantMark[];
}

export interface HttpLaunch {
  url: string;
  local: boolean;
  auth: 'key' | 'oauth' | null;
}

/** What the supervisor needs of an installed module (Task 11's `InstalledModule` adapts to it). */
export type SupervisedModule = {
  id: string;
  name: string;
  manifest: Pick<ModuleManifest, 'tools'>;
  enabled: boolean;
  status: ModuleStatus;
} & ({ kind: 'mcp_stdio' | 'ts'; launch: StdioLaunch } | { kind: 'mcp_http'; launch: HttpLaunch });

export interface SupervisorDeps {
  modules: {
    get(id: string): SupervisedModule | null;
    update(id: string, patch: Partial<Pick<SupervisedModule, 'status' | 'enabled'>>): void;
  };
  secrets: ModuleSecrets;
  /** The running egress proxy and its port; `null`: no module gets network (unless `startProxy`). */
  proxy: ProxyPort | null;
  /** Starts the proxy on the first module that needs network (`proxy` then unused). */
  startProxy?: () => Promise<ProxyPort>;
  /** `modules`: parent of every module folder; `ifaData`: Ifa's own folders (database, models…), never overlapping it. */
  dirs: { modules: string; ifaData: string[] };
  now: () => number;
  reloadTools(): void;
  /** Owner notice (step 6 `submitNotice`, source `ifa`). */
  notice(text: string): void;
  /** The owner's Legba denied paths (`LegbaPolicy.deniedPaths`, `~` expanded), read at each spawn. */
  deniedPaths: () => string[];
  /** Header of an HTTP module (`moduleHttpAuth` for keys, `moduleOAuthAuth` for OAuth). */
  httpAuth?: (m: SupervisedModule & { kind: 'mcp_http' }) => HttpAuth;
  spawn?: StdioDeps['spawn'];
  http?: HttpDeps;
}

export type PinCheck = ReturnType<typeof checkPins>;
type ProxyPort = { egress: Pick<EgressProxy, 'allow' | 'revoke'>; port: number };
const LOG_LINES = 50;

interface Live {
  conn: McpConnection;
  token: string | null;
  idle: NodeJS.Timeout;
}

/** Re-denied inside the home folder whatever the grants (the TCC folders unless granted exactly). */
export const HOME_DENIED_BY_OS: Record<Os, readonly string[]> = {
  macos: [
    'Library/Keychains',
    '.aws',
    '.config/gh',
    '.netrc',
    '.docker',
    '.kube',
    '.npmrc',
    '.config/gcloud',
    '.azure',
    '.git-credentials',
    '.zsh_history',
    '.bash_history',
    '.ssh',
    '.gnupg',
    'Library/Safari',
    'Library/Cookies',
    'Library/Mail',
    'Library/Messages',
    'Library/Application Support/Google/Chrome',
    'Library/Application Support/BraveSoftware',
    'Library/Application Support/Firefox',
    'Library/Application Support/Microsoft Edge',
    'Library/Application Support/Arc',
    'Library/Application Support/Chromium',
    'Library/Application Support/Google/Chrome Beta',
    'Library/Application Support/Google/Chrome Canary',
    'Library/Application Support/Vivaldi',
    'Library/Application Support/com.operasoftware.Opera',
  ],
  windows: [
    '.aws',
    '.azure',
    '.docker',
    '.kube',
    '.npmrc',
    '.netrc',
    '_netrc',
    '.git-credentials',
    '.ssh',
    '.gnupg',
    'AppData/Roaming/GitHub CLI',
    'AppData/Roaming/gcloud',
    'AppData/Roaming/Microsoft/Credentials',
    'AppData/Local/Microsoft/Credentials',
    'AppData/Roaming/Microsoft/Protect',
    'AppData/Roaming/Microsoft/Crypto',
    'AppData/Local/Microsoft/Vault',
    'AppData/Roaming/Microsoft/Windows/PowerShell/PSReadLine',
    'AppData/Local/Google/Chrome',
    'AppData/Local/Microsoft/Edge',
    'AppData/Local/BraveSoftware',
    'AppData/Roaming/Mozilla/Firefox',
    'AppData/Roaming/Opera Software',
    'AppData/Local/Vivaldi',
    'AppData/Local/Chromium',
    'AppData/Roaming/Thunderbird',
  ],
  linux: [
    '.aws',
    '.azure',
    '.docker',
    '.kube',
    '.npmrc',
    '.netrc',
    '.git-credentials',
    '.config/gh',
    '.config/gcloud',
    '.zsh_history',
    '.bash_history',
    '.ssh',
    '.gnupg',
    '.local/share/keyrings',
    '.pki',
    '.mozilla',
    '.thunderbird',
    '.config/google-chrome',
    '.config/chromium',
    '.config/BraveSoftware',
    '.config/microsoft-edge',
    '.config/vivaldi',
    '.config/opera',
    '.local/share/kwalletd',
    '.password-store',
    '.var/app',
    'snap',
  ],
};
/** Privacy-guarded data (TCC on macOS; the user folders and other apps' data elsewhere): denied unless granted exactly. */
export const HOME_TCC_BY_OS: Record<Os, readonly string[]> = {
  macos: [
    'Desktop',
    'Documents',
    'Downloads',
    'Pictures',
    'Library/Mobile Documents',
    'Library/CloudStorage',
    'Library/Containers',
    'Library/Group Containers',
    'Library/Calendars',
    'Library/Reminders',
    'Library/Application Support/AddressBook',
  ],
  windows: ['Desktop', 'Documents', 'Downloads', 'Pictures', 'Music', 'Videos', 'OneDrive', 'AppData/Local/Packages'],
  // shortcut: English XDG names only; localized ones (`Bureau`…) come from the core's `protected_folders` (Task 3).
  linux: ['Desktop', 'Documents', 'Downloads', 'Pictures', 'Music', 'Videos'],
};
const OS = currentOs();
const HOME_DENIED = HOME_DENIED_BY_OS[OS];
const HOME_TCC = HOME_TCC_BY_OS[OS];
/** Per-user temp folders (`$TMPDIR` lives under them). */
const TEMP_ROOTS = ['/private/var/folders', '/var/folders', '/private/tmp', '/tmp'];
/** Never a runtime's read grant: too wide, they hold other apps' data. */
const RUNTIME_REFUSED_BY_OS: Record<Os, readonly string[]> = {
  macos: ['Library', 'Library/Application Support', '.config', '.local', '.local/share'],
  windows: ['AppData', 'AppData/Local', 'AppData/Roaming', 'AppData/LocalLow', 'AppData/Local/Programs'],
  linux: ['.config', '.local', '.local/share', '.var', '.var/app'],
};

/**
 * The read grant a local server's runtime needs: two levels above its real executable (`…/node/v22/bin/node` →
 * `…/node/v22`). Refused when that is `/`, the home folder or above it, a folder right under home or a shared one
 * (`~/Library`, `~/.config`…), or one holding a protected folder: those would expose the owner's data.
 */
export function runtimeRead(command: string, home: string, os: Os = OS): string {
  const runtime = path.dirname(path.dirname(command));
  // Windows compares paths case-insensitively, under the `pathKey` spelling (separator `\`).
  const win = os === 'windows';
  const key = (p: string) => (win ? pathKey('windows', p) : p);
  const sep = win ? '\\' : path.sep;
  const within = (child: string, dir: string) => key(child) === key(dir) || key(child).startsWith(key(dir) + sep);
  const protectedDirs = [...HOME_DENIED_BY_OS[os], ...HOME_TCC_BY_OS[os]].map((p) => path.join(home, p));
  const temps = win ? [path.join(home, 'AppData/Local/Temp'), ...(process.env.TEMP ? [process.env.TEMP] : [])] : TEMP_ROOTS;
  const rel = path.relative(home, runtime);
  const parts = rel.split(path.sep);
  const underHome = rel !== '' && !rel.startsWith('..') && !path.isAbsolute(rel);
  const relKey = (win ? parts.map((x) => x.toLowerCase()) : parts).join('/');
  if (
    runtime === path.parse(runtime).root ||
    key(runtime) === key(home) ||
    within(home, runtime) ||
    (underHome && (parts.length <= 1 || RUNTIME_REFUSED_BY_OS[os].some((r) => (win ? r.toLowerCase() : r) === relKey))) ||
    // Any ~/Library/<X> (caches, preferences, cookies…) and the temp folders (other apps' files).
    (underHome && parts[0]!.toLowerCase() === 'library' && parts.length <= 2) ||
    temps.some((t) => within(runtime, t)) ||
    protectedDirs.some((d) => within(d, runtime))
  ) {
    throw new ToolError('runtime_refused', 'Le programme de ce module est mal placé pour être isolé.');
  }
  return runtime;
}

const realOr = (p: string) => {
  try {
    return fs.realpathSync.native(p);
  } catch {
    return path.resolve(p);
  }
};

/** Starts module processes on first use, stops them when idle or crowded, disables crash loops, enforces pins. */
export class ModuleSupervisor {
  private readonly live = new Map<string, Live>(); // insertion order = least recently used first
  private readonly starting = new Map<string, Promise<McpConnection>>();
  private readonly crashes = new Map<string, number[]>();
  private readonly lastPins = new Map<string, PinCheck>();
  /** Stderr of each module's last process (already redacted), kept after it stops for the journal. */
  private readonly tails = new Map<string, () => string[]>();
  private proxy: ProxyPort | null;
  private proxyStart: Promise<ProxyPort> | null = null;

  constructor(private readonly deps: SupervisorDeps) {
    this.proxy = deps.proxy;
  }

  /** The module's own folder (its working directory). */
  moduleDir(slug: string): string {
    return path.join(realOr(this.deps.dirs.modules), slug);
  }

  isLive(slug: string): boolean {
    return this.live.has(slug);
  }

  /** The module's journal: the last lines its process wrote on stderr (redacted). */
  log(slug: string): string[] {
    return (this.live.get(slug)?.conn.stderrTail ?? this.tails.get(slug) ?? (() => []))().slice(-LOG_LINES);
  }

  /** Stops the module and forgets its pins, crashes and journal (installed, changed, removed). */
  async reset(slug: string): Promise<void> {
    await this.stop(slug);
    this.lastPins.delete(slug);
    this.crashes.delete(slug);
    this.tails.delete(slug);
  }

  /**
   * Starts a module that is not (necessarily) installed in its sandbox, lists its tools and stops it
   * (the install review). Nothing of it is kept; an auth refusal throws `McpAuthError`.
   */
  async probe(m: SupervisedModule): Promise<RemoteTool[]> {
    const { conn, token } = await this.open(m, true);
    try {
      return await conn.listTools();
    } finally {
      if (token) this.proxy?.egress.revoke(token);
      await conn.close().catch(() => {});
    }
  }

  /** Pins seen at the last (re)connect or `tools/list_changed`; Task 14 exposes only `unchanged`. */
  pins(slug: string): PinCheck | undefined {
    return this.lastPins.get(slug);
  }

  async connection(slug: string): Promise<McpConnection> {
    const hit = this.live.get(slug);
    if (hit) {
      this.live.delete(slug);
      this.live.set(slug, hit);
      hit.idle.refresh();
      return hit.conn;
    }
    const pending = this.starting.get(slug);
    if (pending) return pending;
    const m = this.deps.modules.get(slug);
    if (!m) throw new ToolError('module_unavailable', 'Ce module n’est pas installé.');
    if (!m.enabled || m.status === 'failed') throw new ToolError('module_disabled', 'Ce module est désactivé.');
    const recent = this.recentCrashes(slug);
    if (recent.length > 0) {
      const wait = BACKOFF_MS[Math.min(recent.length, BACKOFF_MS.length) - 1];
      if (this.deps.now() - recent[recent.length - 1] < wait) {
        throw new ToolError('module_restarting', 'Le module redémarre, réessaie dans un instant.');
      }
    }
    const p = this.start(m).finally(() => this.starting.delete(slug));
    this.starting.set(slug, p);
    return p;
  }

  async stop(slug: string): Promise<void> {
    const l = this.live.get(slug);
    if (!l) return;
    this.forget(slug, l);
    await l.conn.close();
  }

  async stopAll(): Promise<void> {
    await Promise.allSettled([...this.starting.values()]);
    await Promise.all([...this.live.keys()].map((s) => this.stop(s)));
  }

  private recentCrashes(slug: string): number[] {
    const since = this.deps.now() - CRASH_WINDOW_MS;
    return (this.crashes.get(slug) ?? []).filter((t) => t > since);
  }

  private forget(slug: string, l: Live): void {
    if (this.live.get(slug) !== l) return;
    this.live.delete(slug);
    clearTimeout(l.idle);
    this.tails.set(slug, l.conn.stderrTail);
    if (l.token) this.proxy?.egress.revoke(l.token);
  }

  /** One process (or HTTP session) of `m`, with its proxy token. */
  /** `ownerClick`: an install review or approval, where the grants' folders may be read for the deep checks. */
  private async open(m: SupervisedModule, ownerClick = false): Promise<{ conn: McpConnection; token: string | null }> {
    if (m.kind === 'mcp_http') {
      const auth = this.deps.httpAuth?.(m);
      if (!auth) throw new ToolError('module_unavailable', 'Ce module ne peut pas être joint.');
      const conn = await McpConnection.http({ slug: m.id, url: m.launch.url, local: m.launch.local, auth, authKind: m.launch.auth ?? undefined }, this.deps.http);
      return { conn, token: null };
    }
    if (!ownerClick && !grantsUnchanged(m.launch)) {
      // Moved, replaced or unreadable since the owner approved it: the owner looks again (no scan from here).
      this.deps.modules.update(m.id, { status: 'needs_approval' });
      this.deps.reloadTools();
      throw new ToolError('module_unavailable', 'Les dossiers autorisés de ce module ont changé : approuvez-les à nouveau dans les réglages.');
    }
    const launch = await this.stdioLaunch(m.id, m.launch, ownerClick);
    try {
      return { conn: await McpConnection.stdio(launch.spec, { spawn: this.deps.spawn }), token: launch.token };
    } catch (e) {
      if (launch.token) this.proxy?.egress.revoke(launch.token);
      throw e;
    }
  }

  /** The runtime folder a local module gets to read (shown on the review card). */
  runtimeOf(launch: StdioLaunch): string {
    const env0 = moduleEnv({ moduleDir: '/', tmpDir: '/', proxy: null, declared: {}, secrets: {} });
    return runtimeRead(resolveCommand(launch.command, env0.PATH), realOr(os.homedir()));
  }

  private async start(m: SupervisedModule): Promise<McpConnection> {
    // Modules still starting count too.
    const others = () => this.live.size + this.starting.size - (this.starting.has(m.id) ? 1 : 0);
    while (this.live.size > 0 && others() >= MAX_LIVE) await this.stop(this.live.keys().next().value!);
    let opened: { conn: McpConnection; token: string | null };
    try {
      opened = await this.open(m);
    } catch (e) {
      if (e instanceof McpAuthError) {
        this.deps.modules.update(m.id, { status: e.status });
        this.deps.reloadTools();
        throw new ToolError('module_unauthorized', 'Ce module refuse la connexion : reconnecte-le dans les réglages.');
      }
      throw e;
    }
    const { conn, token } = opened;
    // Nothing can be called before the pins say which tools may run.
    conn.allowed = new Set();
    try {
      await this.applyPins(m.id, conn);
    } catch (e) {
      if (token) this.proxy?.egress.revoke(token);
      await conn.close().catch(() => {});
      throw e instanceof ToolError ? e : new ToolError('module_unavailable', 'Le module n’a pas pu démarrer.');
    }
    const idle = setTimeout(() => void this.stop(m.id), MODULE_IDLE_STOP_MS);
    idle.unref();
    const l: Live = { conn, token, idle };
    this.live.set(m.id, l);
    void conn.closed.then((reason) => this.closed(m, l, reason));
    conn.onToolsChanged(() => void this.applyPins(m.id, conn).catch(() => void this.stop(m.id)));
    return conn;
  }

  /** Hides every tool that is not exactly as pinned; changed or new ones put the module in `needs_approval`. */
  private async applyPins(slug: string, conn: McpConnection): Promise<void> {
    const m = this.deps.modules.get(slug);
    if (!m) throw new ToolError('module_unavailable', 'Ce module n’est pas installé.');
    const r = checkPins(m.manifest, await conn.listTools());
    conn.allowed = new Set(r.unchanged);
    const before = this.lastPins.get(slug);
    this.lastPins.set(slug, r);
    if ((r.changed.length > 0 || r.added.length > 0) && m.status !== 'needs_approval') {
      this.deps.modules.update(slug, { status: 'needs_approval' });
    }
    if (JSON.stringify(before ?? { unchanged: r.unchanged, changed: [], added: [], removed: [] }) !== JSON.stringify(r)) {
      this.deps.reloadTools();
    }
  }

  private closed(m: SupervisedModule, l: Live, reason: CloseReason): void {
    this.forget(m.id, l);
    if (reason === 'closed') return;
    const recent = [...this.recentCrashes(m.id), this.deps.now()];
    this.crashes.set(m.id, recent);
    if (recent.length < MAX_CRASHES) return;
    this.deps.modules.update(m.id, { status: 'failed', enabled: false });
    this.deps.reloadTools();
    this.deps.notice(`Le module ${m.name} a été désactivé`);
  }

  /** Folders, profile, environment and proxy token of a local module process. */
  private async stdioLaunch(slug: string, launch: StdioLaunch, ownerClick: boolean) {
    const root = realOr(this.deps.dirs.modules);
    const moduleDir = path.join(root, slug);
    const tmpDir = path.join(moduleDir, 'tmp');
    fs.mkdirSync(path.join(moduleDir, 'home'), { recursive: true });
    fs.mkdirSync(tmpDir, { recursive: true });
    const env0 = moduleEnv({ moduleDir, tmpDir, proxy: null, declared: {}, secrets: {} });
    const command = resolveCommand(launch.command, env0.PATH);
    const home = realOr(os.homedir());
    const runtime = runtimeRead(command, home);
    const code = path.join(moduleDir, 'code');
    if (launch.code) {
      // The module's code must be the real folder Ifa copied, not a link the module planted.
      const st = fs.lstatSync(code, { throwIfNoEntry: false });
      if (!st?.isDirectory() || st.isSymbolicLink() || realOr(code) !== code || !launch.args.includes(code)) {
        throw new ToolError('module_unavailable', 'Le code de ce module a été déplacé ou remplacé.');
      }
    }
    // Keys, credentials, browser profiles, mail: never granted, not even a folder inside them. On the owner's click
    // the paths are resolved on disk; at a start only the stored real paths are compared (nothing read inside a grant).
    const inside = ownerClick ? insideResolved : insideLower;
    if ([...launch.readPaths, ...launch.writePaths].some((g) => HOME_DENIED.some((p) => inside(g, path.join(home, p))))) {
      throw new Error('sandbox: grant inside a folder that can never be granted');
    }
    // The deep write checks (git repositories above and below) read the folders: owner's click only, then kept.
    if (ownerClick && launch.writePaths.some((w) => writeGrantRefused(w, home))) {
      throw new ToolError('write_refused', 'Un dossier modifié par ce module est hors de votre dossier personnel, caché, dans Bibliothèque ou Applications, ou dans un dépôt git.');
    }
    const grants = new Set([...launch.readPaths, ...launch.writePaths]);
    const siblings = fs
      .readdirSync(root, { withFileTypes: true })
      .filter((d) => d.isDirectory() && d.name !== slug)
      .map((d) => path.join(root, d.name));
    const deniedReads = [
      ...this.deps.dirs.ifaData.map(realOr),
      ...siblings,
      ...HOME_DENIED.map((p) => path.join(home, p)),
      ...HOME_TCC.map((p) => path.join(home, p)).filter((p) => !grants.has(p)),
      // Relative entries match nothing in Legba either.
      // Never resolved inside a privacy-guarded folder (that would read it at a start).
      ...this.deps.deniedPaths()
        .filter((p) => path.isAbsolute(p))
        .map((p) => (HOME_TCC.some((t) => insideLower(p, path.join(home, t))) ? path.resolve(p) : realOr(p))),
    ];
    let token: string | null = null;
    let proxy: { port: number; token: string } | null = null;
    if (launch.network !== 'none') {
      if (!this.proxy && this.deps.startProxy) {
        this.proxyStart ??= this.deps.startProxy();
        this.proxy = await this.proxyStart.catch(() => null);
        if (!this.proxy) this.proxyStart = null;
      }
      if (!this.proxy) throw new ToolError('module_unavailable', 'Le réseau des modules n’est pas disponible.');
      token = randomBytes(24).toString('hex');
      proxy = { port: this.proxy.port, token };
    }
    const profile = seatbeltProfile({
      moduleDir,
      tmpDir,
      runtimeReads: [runtime],
      readPaths: launch.readPaths,
      writePaths: launch.writePaths,
      deniedReads,
      proxyPort: proxy?.port ?? null,
      ...(launch.code ? { readOnly: [code] } : {}),
    });
    const secrets = await moduleSecretEnv(this.deps.secrets, slug, launch.secrets);
    const env = moduleEnv({ moduleDir, tmpDir, proxy, declared: launch.env, secrets });
    if (token && launch.network !== 'none') this.proxy!.egress.allow(token, launch.network);
    return { token, spec: { slug, command, args: launch.args, env, profile, cwd: moduleDir } };
  }
}

/** Lower-cased path containment, strings only (no disk access). */
function insideLower(child: string, parent: string): boolean {
  const c = child.toLowerCase();
  const p = parent.toLowerCase();
  return c === p || c.startsWith(p + '/');
}

/**
 * Each grant is the folder the owner approved: one `stat` per grant (never a listing or a read inside it), same
 * `dev`/`ino`, or still absent when it was absent. A grant without a mark is a change.
 */
export function grantsUnchanged(launch: StdioLaunch): boolean {
  const marks = launch.grantMarks ?? [];
  const host = launch.code ? launch.readPaths[0] : undefined;
  const grants = [...launch.readPaths, ...launch.writePaths].filter((p) => p !== host);
  if (!grants.every((p) => marks.some((g) => g.path === p))) return false;
  return marks.every((g) => {
    let st: fs.BigIntStats | undefined;
    try {
      st = fs.statSync(g.path, { bigint: true, throwIfNoEntry: false });
    } catch {
      return false;
    }
    return st ? String(st.dev) === g.dev && String(st.ino) === g.ino : g.dev === null;
  });
}

/**
 * Absolute real path of `cmd`, looked up in the module's `PATH` when bare. Windows: `;`-separated `PATH`, and a name
 * is tried as given when it has an extension, then with each `PATHEXT` extension (`npx` → `npx.CMD`).
 */
export function resolveCommand(cmd: string, searchPath: string, os: Os = OS, pathext: string = process.env.PATHEXT ?? '.COM;.EXE;.BAT;.CMD'): string {
  const win = os === 'windows';
  const exts = win ? pathext.split(';').filter(Boolean) : [];
  const names = win ? [...(path.extname(cmd) ? [cmd] : []), ...exts.map((e) => cmd + e)] : [cmd];
  const candidates = cmd.includes('/') || (win && cmd.includes('\\'))
    ? names
    : searchPath.split(win ? ';' : ':').flatMap((d) => names.map((n) => path.join(d, n)));
  for (const c of candidates) {
    if (!path.isAbsolute(c)) continue;
    try {
      fs.accessSync(c, fs.constants.X_OK);
      return fs.realpathSync.native(c);
    } catch {
      // next candidate
    }
  }
  throw new ToolError('module_unavailable', 'Le programme de ce module est introuvable.');
}
