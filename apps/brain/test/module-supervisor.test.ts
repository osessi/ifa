import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, afterEach, beforeAll, describe, expect, it, onTestFinished, vi } from 'vitest';
import { clearKnownSecrets } from '../src/log/redact.js';
import { toolHash, type ModuleManifest } from '../src/modules/manifest.js';
import { McpConnection, type RemoteTool, type StdioDeps } from '../src/modules/mcp.js';
import { MODULE_IDLE_STOP_MS, ModuleSupervisor, grantsUnchanged, runtimeRead, type SupervisedModule } from '../src/modules/supervisor.js';
import { writeGrantRefused } from '../src/modules/sandbox.js';

// The profiles checked here are macOS sandbox profiles, with macOS protected folders.
vi.hoisted(() => {
  process.env.IFA_TEST_OS ??= 'macos';
});

const FAKE = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../../bench/modules/fake-server.mjs');
const plainSpawn: StdioDeps['spawn'] = (cmd, args, o) => spawn(cmd, args, { env: o.env, cwd: o.cwd });

let serverTools: RemoteTool[];
let root: string;

beforeAll(async () => {
  const c = await McpConnection.stdio(
    { slug: 'fake', command: process.execPath, args: [FAKE], env: {}, profile: '', cwd: os.tmpdir() },
    { spawn: plainSpawn },
  );
  serverTools = await c.listTools();
  await c.close();
  root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'ifa-sup-')));
});
afterAll(() => fs.rmSync(root, { recursive: true, force: true }));

function manifestOf(id: string, tools: RemoteTool[]): ModuleManifest {
  return {
    id,
    name: id[0].toUpperCase() + id.slice(1),
    version: '1.0.0',
    kind: 'mcp_stdio',
    permissions: { network: 'none', read: [], write: [] },
    tools: tools.map((t) => ({
      name: t.name,
      exposedName: `mod_${id}_${t.name}`,
      description: t.description,
      risk: 'read',
      inputSchema: t.inputSchema as Record<string, unknown>,
      timeoutMs: 30_000,
      hash: toolHash(t),
    })),
  };
}

function setup(o: { ids?: string[]; tools?: RemoteTool[]; secrets?: Record<string, string>; args?: string[]; deniedPaths?: string[] } = {}) {
  const ids = o.ids ?? ['fake'];
  const mods = new Map<string, SupervisedModule>(
    ids.map((id) => [
      id,
      {
        id,
        name: id[0].toUpperCase() + id.slice(1),
        kind: 'mcp_stdio',
        launch: { command: process.execPath, args: [FAKE, ...(o.args ?? [])], env: {}, secrets: Object.keys(o.secrets ?? {}), network: 'none', readPaths: [], writePaths: [] },
        manifest: manifestOf(id, o.tools ?? serverTools),
        enabled: true,
        status: 'ok',
      },
    ]),
  );
  let now = 1_000_000;
  const t = {
    mods,
    update: vi.fn((id: string, patch: Partial<Pick<SupervisedModule, 'status' | 'enabled'>>) => Object.assign(mods.get(id)!, patch)),
    reloadTools: vi.fn(),
    notice: vi.fn(),
    advance: (ms: number) => (now += ms),
    sup: undefined as unknown as ModuleSupervisor,
    profiles: [] as string[],
  };
  t.sup = new ModuleSupervisor({
    modules: { get: (id) => mods.get(id) ?? null, update: t.update },
    secrets: { get: async (_slug, name) => o.secrets?.[name] ?? null },
    proxy: null,
    dirs: { modules: root, ifaData: [path.join(root, 'ifa-data')] },
    now: () => now,
    reloadTools: t.reloadTools,
    notice: t.notice,
    deniedPaths: () => o.deniedPaths ?? [],
    spawn: (cmd, args, so) => (t.profiles.push(so.profile), plainSpawn!(cmd, args, so)),
  });
  sups.push(t.sup);
  return t;
}
const sups: ModuleSupervisor[] = [];
const call = async (sup: ModuleSupervisor, slug: string, name: string, args: Record<string, unknown> = {}) =>
  (await sup.connection(slug)).call(name, args, { signal: new AbortController().signal, timeoutMs: 5_000 });
const PENDING = Symbol('pending');
// Waits ~100 ms without setTimeout (faked in the idle test).
const realPause = () =>
  new Promise<typeof PENDING>((r) => {
    const end = Date.now() + 100;
    const tick = () => (Date.now() >= end ? r(PENDING) : setImmediate(tick));
    tick();
  });
const state = (p: Promise<unknown>) => Promise.race([p, realPause()]);

afterEach(async () => {
  vi.useRealTimers();
  await Promise.all(sups.splice(0).map((s) => s.stopAll()));
  clearKnownSecrets();
});

describe('module supervisor', () => {
  it('starts_on_first_call_and_reuses', async () => {
    const t = setup();
    const a = await t.sup.connection('fake');
    expect(await t.sup.connection('fake')).toBe(a);
    expect((await call(t.sup, 'fake', 'echo', { text: 'hi' })).text).toBe('hi');
    expect(t.update).not.toHaveBeenCalled();
    await expect(t.sup.connection('nope')).rejects.toMatchObject({ code: 'module_unavailable' });
  });

  it('crash_loop_disables_module', async () => {
    const t = setup();
    for (const wait of [1_000, 5_000]) {
      const c = await t.sup.connection('fake');
      await expect(call(t.sup, 'fake', 'crash')).rejects.toBeTruthy();
      await c.closed;
      // Backoff: no restart before the delay.
      await expect(t.sup.connection('fake')).rejects.toMatchObject({ code: 'module_restarting' });
      t.advance(wait);
    }
    const c = await t.sup.connection('fake');
    await expect(call(t.sup, 'fake', 'crash')).rejects.toBeTruthy();
    await c.closed;
    await vi.waitFor(() => expect(t.update).toHaveBeenCalledWith('fake', { status: 'failed', enabled: false }));
    expect(t.notice).toHaveBeenCalledWith('Le module Fake a été désactivé');
    expect(t.reloadTools).toHaveBeenCalled();
    await expect(t.sup.connection('fake')).rejects.toMatchObject({ code: 'module_disabled' });
  });

  it('crashes_spread_out_do_not_disable', async () => {
    const t = setup();
    for (let i = 0; i < 3; i++) {
      const c = await t.sup.connection('fake');
      await expect(call(t.sup, 'fake', 'crash')).rejects.toBeTruthy();
      await c.closed;
      t.advance(6 * 60_000);
    }
    expect(t.update).not.toHaveBeenCalled();
    expect((await call(t.sup, 'fake', 'echo', { text: 'up' })).text).toBe('up');
  });

  it('legba_denied_paths_denied_in_the_profile', async () => {
    // Outside the modules folder (its sub-folders are denied as sibling modules anyway).
    const denied = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'ifa-denied-')));
    onTestFinished(() => fs.rmSync(denied, { recursive: true, force: true }));
    const t = setup({ deniedPaths: [denied + '/', 'relative/ignored'] });
    await t.sup.connection('fake');
    const [profile] = t.profiles;
    expect(profile).toContain(`(deny file-read* (subpath "${denied}"))`);
    expect(profile).toContain(`(deny file-write* (subpath "${denied}"))`);
    expect(profile).not.toContain('relative/ignored');
  });

  it('idle_process_stopped', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const t = setup();
    const c = await t.sup.connection('fake');
    vi.advanceTimersByTime(MODULE_IDLE_STOP_MS - 1);
    expect(await state(c.closed)).toBe(PENDING);
    await t.sup.connection('fake'); // a call resets the idle timer
    vi.advanceTimersByTime(MODULE_IDLE_STOP_MS - 1);
    expect(await state(c.closed)).toBe(PENDING);
    vi.advanceTimersByTime(1);
    vi.useRealTimers();
    expect(await c.closed).toBe('closed');
    expect(t.update).not.toHaveBeenCalled(); // an idle stop is not a crash
  });

  it('runtime_under_library_refused', () => {
    const home = '/Users/ada';
    // A pnpm global bin (~/Library/pnpm/<bin>) would grant all of ~/Library.
    for (const cmd of ['/Users/ada/Library/pnpm/server', '/Users/ada/.config/x/server', '/Users/ada/bin/server', '/usr/server', '/Users/ada/Library/Application Support/x/server']) {
      expect(() => runtimeRead(cmd, home), cmd).toThrow(expect.objectContaining({ code: 'runtime_refused' }));
    }
    // A runtime holding a protected folder: refused.
    expect(() => runtimeRead('/Users/ada/Library/Containers/bin/server', home)).toThrow();
    // Any ~/Library/<X> (caches, cookies…) and the temp folders: refused.
    for (const cmd of ['/Users/ada/Library/Caches/bin/server', '/Users/ada/Library/HTTPStorages/bin/x', '/private/var/folders/ab/cd/T/bin/node', '/tmp/x/bin/node']) {
      expect(() => runtimeRead(cmd, home), cmd).toThrow(expect.objectContaining({ code: 'runtime_refused' }));
    }
    expect(runtimeRead('/Users/ada/Library/Python/3.12/bin/python3', home)).toBe('/Users/ada/Library/Python/3.12');
    expect(runtimeRead('/Users/ada/.nvm/versions/node/v22.1.0/bin/node', home)).toBe('/Users/ada/.nvm/versions/node/v22.1.0');
    expect(runtimeRead('/usr/local/Cellar/node/22.1.0/bin/node', home)).toBe('/usr/local/Cellar/node/22.1.0');
  });

  it('new_protected_locations_denied_in_every_profile', async () => {
    const t = setup();
    await call(t.sup, 'fake', 'echo', { text: 'x' });
    const profile = t.profiles.at(-1)!;
    const home = fs.realpathSync(os.homedir());
    for (const p of ['Library/Mobile Documents', 'Library/CloudStorage', 'Library/Containers', 'Library/Group Containers', 'Library/Calendars', 'Library/Application Support/AddressBook', '.aws', '.config/gh', '.netrc', '.docker', '.kube', '.npmrc', '.config/gcloud', '.azure', '.git-credentials', '.zsh_history', '.bash_history', 'Library/Application Support/Google/Chrome Beta', 'Library/Application Support/Vivaldi']) {
      expect(profile, p).toContain(`(deny file-read* (subpath "${path.join(home, p)}"))`);
    }
    // Browser profiles at any depth, under any grant; command-line credentials only in the owner's home.
    for (const n of ['/Library/Application Support/Google/Chrome Canary', '/Library/Application Support/com.operasoftware.Opera']) expect(profile).toContain(`(regex #"${n.replace(/\./g, '\\.')}(/|$)")`);
    expect(profile).not.toContain('(regex #"/\\.npmrc(/|$)")');
  });

  it('write_grant_allowlist', async () => {
    const home = '/Users/ada';
    const refused = [
      // Outside home: Homebrew's Cellar and libraries, app bundles, system folders.
      '/opt/homebrew/Cellar/git/2.45/bin',
      '/usr/local/lib',
      '/usr/local/opt/x',
      '/Applications/Ifa.app/Contents',
      '/Library/LaunchDaemons',
      '/tmp/x',
      // Home itself, right under it, dot entries, Library, Applications.
      '/Users/ada',
      '/Users/ada/Projets',
      '/Users/ada/bin',
      '/Users/ada/.cargo/bin',
      '/Users/ada/.config/zsh',
      '/Users/ada/.oh-my-zsh/custom',
      '/Users/ada/Library/Services',
      '/Users/ada/Library/LaunchAgents/x',
      '/Users/ada/Library/Application Support/Notes',
      '/Users/ada/Applications/Tools',
      // Case variants of paths that do not exist yet (APFS is case-insensitive).
      '/Users/ada/.ZSHENV',
      '/Users/ada/LIBRARY/LaunchAgents',
      '/Users/ada/APPLICATIONS/x',
      '/USERS/ADA/.Zlogin',
    ];
    for (const g of refused) expect(writeGrantRefused(g, home), g).toBe(true);
    for (const g of ['/Users/ada/Projets/notes', '/Users/ada/Documents/Factures', '/USERS/ada/Projets/x/y']) expect(writeGrantRefused(g, home), g).toBe(false);
    // The supervisor refuses to start a module with such a grant, with its own reason.
    const t = setup();
    t.mods.get('fake')!.launch = { ...(t.mods.get('fake')!.launch as object), writePaths: ['/opt/homebrew/Cellar'] } as never;
    await expect(t.sup.probe(t.mods.get('fake')!)).rejects.toMatchObject({ code: 'write_refused' });
  });

  it('write_grant_in_or_holding_a_git_repo_refused', () => {
    const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'ifa-wg-')));
    try {
      const home = path.join(root, 'home');
      fs.mkdirSync(path.join(home, 'Projets', 'app', '.git'), { recursive: true });
      fs.mkdirSync(path.join(home, 'Projets', 'app', 'src'), { recursive: true });
      fs.mkdirSync(path.join(home, 'Projets', 'notes'), { recursive: true });
      expect(writeGrantRefused(path.join(home, 'Projets', 'app'), home)).toBe(true);
      expect(writeGrantRefused(path.join(home, 'Projets', 'app', 'src'), home)).toBe(true);
      expect(writeGrantRefused(path.join(home, 'Projets', 'notes'), home)).toBe(false);
      // A repository below the grant, whatever the case of its `.git`.
      fs.mkdirSync(path.join(home, 'Projets', 'work', 'a', 'b', 'c', '.GIT'), { recursive: true });
      expect(writeGrantRefused(path.join(home, 'Projets', 'work'), home)).toBe(true);
      // Under a link and not created yet: judged from where the link points.
      fs.symlinkSync(path.join(home, 'Projets', 'app'), path.join(home, 'Projets', 'link'));
      expect(writeGrantRefused(path.join(home, 'Projets', 'link', 'new', 'dir'), home)).toBe(true);
      // Too deep or too big to scan: refused.
      fs.mkdirSync(path.join(home, 'Projets', 'deep', '1', '2', '3', '4', '5', '6', '7'), { recursive: true });
      expect(writeGrantRefused(path.join(home, 'Projets', 'deep'), home)).toBe(true);
      // node_modules is skipped.
      fs.mkdirSync(path.join(home, 'Projets', 'web', 'node_modules', 'x', '.git'), { recursive: true });
      expect(writeGrantRefused(path.join(home, 'Projets', 'web'), home)).toBe(false);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  it('grant_inside_owner_credentials_refused', async () => {
    const home = fs.realpathSync(os.homedir());
    for (const g of [path.join(home, '.aws', 'sso'), path.join(home, '.SSH', 'keys'), path.join(home, '.config', 'gcloud', 'x')]) {
      const t = setup();
      t.mods.get('fake')!.launch = { ...(t.mods.get('fake')!.launch as object), readPaths: [g] } as never;
      await expect(t.sup.probe(t.mods.get('fake')!), g).rejects.toThrow(/sandbox: grant inside a folder that can never be granted/);
      // At a start too, from the stored path alone (the mark says it is unchanged).
      t.mods.get('fake')!.launch = { ...(t.mods.get('fake')!.launch as object), readPaths: [g], grantMarks: [{ from: g, path: g, dev: null, ino: null }] } as never;
      await expect(t.sup.connection('fake'), g).rejects.toThrow(/sandbox: grant inside a folder that can never be granted/);
    }
  });

  it('start_reads_nothing_inside_a_grant_and_a_changed_grant_needs_approval', async () => {
    const base = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'ifa-gm-')));
    try {
      const grant = path.join(base, 'Projets', 'notes');
      fs.mkdirSync(grant, { recursive: true });
      fs.writeFileSync(path.join(grant, 'a.txt'), 'x');
      const st = fs.statSync(grant, { bigint: true });
      const mark = { from: grant, path: grant, dev: String(st.dev), ino: String(st.ino) };
      const t = setup();
      t.mods.get('fake')!.launch = { ...(t.mods.get('fake')!.launch as object), writePaths: [grant], grantMarks: [mark] } as never;
      const touched: string[] = [];
      const keys = ['readdirSync', 'readFileSync', 'existsSync', 'lstatSync', 'statSync', 'realpathSync', 'opendirSync'] as const;
      const origs = keys.map((k) => (fs[k] as (...a: unknown[]) => unknown).bind(fs));
      const spies = keys.map((k, i) =>
        vi.spyOn(fs, k).mockImplementation(((p: unknown, ...rest: unknown[]) => {
          touched.push(`${k} ${String(p)}`);
          return origs[i]!(p, ...rest);
        }) as never),
      );
      const nativeOrig = fs.realpathSync.native.bind(fs);
      const native = vi.spyOn(fs.realpathSync, 'native').mockImplementation(((p: fs.PathLike) => {
        touched.push(`realpath ${String(p)}`);
        return nativeOrig(p);
      }) as never);
      try {
        await call(t.sup, 'fake', 'echo', { text: 'x' });
      } finally {
        spies.forEach((sp) => sp.mockRestore());
        native.mockRestore();
      }
      // One stat of the grant folder itself; nothing listed, resolved or read inside it.
      const atGrant = touched.filter((x) => x.endsWith(` ${grant}`) || x.includes(`${grant}/`));
      expect(atGrant).toEqual([`statSync ${grant}`]);
      // Replaced by another folder of the same name: not started, back to the owner.
      await t.sup.reset('fake');
      fs.rmSync(grant, { recursive: true });
      fs.mkdirSync(grant);
      await expect(t.sup.connection('fake')).rejects.toMatchObject({ code: 'module_unavailable' });
      expect(t.update).toHaveBeenCalledWith('fake', { status: 'needs_approval' });
      // A grant with no mark at all: the same.
      const u = setup();
      u.mods.get('fake')!.launch = { ...(u.mods.get('fake')!.launch as object), writePaths: [grant] } as never;
      await expect(u.sup.connection('fake')).rejects.toMatchObject({ code: 'module_unavailable' });
      expect(u.update).toHaveBeenCalledWith('fake', { status: 'needs_approval' });
    } finally {
      fs.rmSync(base, { recursive: true, force: true });
    }
  });

  it('write_grant_under_a_symlinked_parent_resolved', () => {
    // A missing path under a link is judged where the link points (as Seatbelt does).
    const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'ifa-wg-')));
    try {
      const home = path.join(root, 'home');
      fs.mkdirSync(path.join(home, 'Projets'), { recursive: true });
      fs.mkdirSync(path.join(home, 'Library'));
      fs.symlinkSync(path.join(home, 'Library'), path.join(home, 'Projets', 'lib'));
      expect(writeGrantRefused(path.join(home, 'Projets', 'lib', 'LaunchAgents'), home)).toBe(true);
      expect(writeGrantRefused(path.join(home, 'Projets', 'notes'), home)).toBe(false);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  it('connection_reachable_only_after_its_pins', async () => {
    const t = setup();
    const pending = t.sup.connection('fake');
    // Starting: not live yet, so no second caller can reach it before the pins are applied.
    expect(t.sup.isLive('fake')).toBe(false);
    const conn = await pending;
    expect(t.sup.isLive('fake')).toBe(true);
    expect(conn.allowed).toEqual(new Set(serverTools.map((x) => x.name)));
  });

  it('lru_keeps_four', async () => {
    const t = setup({ ids: ['aa', 'bb', 'cc', 'dd', 'ee'] });
    const conns = [];
    for (const id of ['aa', 'bb', 'cc', 'dd']) conns.push(await t.sup.connection(id));
    await t.sup.connection('aa'); // most recently used now
    conns.push(await t.sup.connection('ee'));
    expect(await conns[1].closed).toBe('closed'); // bb was the least recently used
    for (const i of [0, 2, 3, 4]) expect(await state(conns[i].closed)).toBe(PENDING);
  });

  it('rug_pull_hides_changed_tool', async () => {
    const t = setup();
    await call(t.sup, 'fake', 'mutate');
    await vi.waitFor(() => expect(t.update).toHaveBeenCalledWith('fake', { status: 'needs_approval' }));
    expect(t.reloadTools).toHaveBeenCalled();
    expect(t.sup.pins('fake')).toMatchObject({ changed: ['echo'], added: ['extra'] });
    await expect(call(t.sup, 'fake', 'echo', { text: 'x' })).rejects.toMatchObject({ code: 'tool_hidden' });
    await expect(call(t.sup, 'fake', 'extra')).rejects.toMatchObject({ code: 'tool_hidden' });
    expect((await call(t.sup, 'fake', 'parts')).text).toBe('a\nb');
  });

  it('new_tool_needs_approval', async () => {
    const pinned = serverTools.filter((x) => x.name !== 'fail');
    pinned.push({ name: 'gone', description: 'Removed later.', inputSchema: { type: 'object' }, annotations: {} });
    const t = setup({ tools: pinned });
    await t.sup.connection('fake');
    expect(t.update).toHaveBeenCalledWith('fake', { status: 'needs_approval' });
    expect(t.sup.pins('fake')).toMatchObject({ added: ['fail'], removed: ['gone'] });
    await expect(call(t.sup, 'fake', 'fail')).rejects.toMatchObject({ code: 'tool_hidden' });
    await expect(call(t.sup, 'fake', 'gone')).rejects.toMatchObject({ code: 'tool_hidden' });
    expect((await call(t.sup, 'fake', 'echo', { text: 'ok' })).text).toBe('ok');
  });

  it('secrets_reach_env_only_and_stay_redacted', async () => {
    const secret = 'zq9-supervised-module-secret';
    const t = setup({ secrets: { API_KEY: secret } });
    const c = await t.sup.connection('fake');
    await call(t.sup, 'fake', 'leak');
    await vi.waitFor(() => expect(c.stderrTail()).toEqual(['debug: using key [secret]']));
  });
});
