import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { build } from 'esbuild';
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest';
import { toolHash, type ModuleManifest } from '../src/modules/manifest.js';
import { McpConnection, type StdioDeps } from '../src/modules/mcp.js';
import { supervisedOf, type InstalledModule } from '../src/modules/store.js';
import { ModuleSupervisor } from '../src/modules/supervisor.js';

const here = path.dirname(fileURLToPath(import.meta.url));
const HELLO = path.resolve(here, '../../../bench/modules/hello-module');
// Own process group, like `sandboxedSpawn`: stopping a module stops what it started.
const plainSpawn: StdioDeps['spawn'] = (cmd, args, o) => spawn(cmd, args, { env: o.env, cwd: o.cwd, detached: true });
const signal = () => new AbortController().signal;

let dir: string;
let host: string;
const open: (McpConnection | ModuleSupervisor)[] = [];

beforeAll(async () => {
  dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'ifa-host-')));
  host = path.join(dir, 'module-host.mjs');
  // Bundled like `build.mjs` does, so the test runs what ships.
  await build({
    entryPoints: [path.resolve(here, '../src/modules/host.ts')],
    outfile: host,
    bundle: true,
    platform: 'node',
    format: 'esm',
    target: 'node22',
    logLevel: 'silent',
    banner: { js: "import { createRequire as __ifaCreateRequire } from 'node:module'; const require = __ifaCreateRequire(import.meta.url);" },
  });
}, 60_000);
afterEach(async () => {
  await Promise.all(open.splice(0).map((c) => (c instanceof McpConnection ? c.close() : c.stopAll())));
});
afterAll(() => fs.rmSync(dir, { recursive: true, force: true }));

async function connect(folder: string): Promise<McpConnection> {
  const c = await McpConnection.stdio(
    { slug: 'hello', command: process.execPath, args: [host, folder], env: {}, profile: '', cwd: folder },
    { spawn: plainSpawn },
  );
  open.push(c);
  return c;
}

function moduleFolder(name: string, manifest: unknown, code: string): string {
  const folder = path.join(dir, name);
  fs.mkdirSync(folder, { recursive: true });
  fs.writeFileSync(path.join(folder, 'module.json'), JSON.stringify(manifest));
  fs.writeFileSync(path.join(folder, 'index.mjs'), code);
  return folder;
}

const tsManifest = (tools: { name: string; export: string }[]) => ({
  name: 'T',
  version: '1.0.0',
  entry: 'index.mjs',
  permissions: { network: 'none', read: [], write: [] },
  tools: tools.map((t) => ({ ...t, description: `Tool ${t.name}.`, risk: 'read', input: { type: 'object' } })),
});

describe('TypeScript module host', () => {
  it('host_serves_manifest_functions', async () => {
    const c = await connect(HELLO);
    const tools = await c.listTools();
    expect(tools.map((t) => t.name)).toEqual(['hello', 'sum', 'boom', 'env_names']);
    expect(tools[0]).toMatchObject({ description: 'Greets someone by name.', inputSchema: { type: 'object', required: ['name'] } });
    // `console.log` inside a function does not break the protocol.
    expect(await c.call('hello', { name: 'Ada' }, { signal: signal(), timeoutMs: 5_000 })).toEqual({ isError: false, text: 'Hello, Ada!', dropped: 0 });
    expect((await c.call('sum', { a: 2, b: 3 }, { signal: signal(), timeoutMs: 5_000 })).text).toBe('{"total":5}');
    const unknown = await c.call('nope', {}, { signal: signal(), timeoutMs: 5_000 });
    expect(unknown.isError).toBe(true);
  });

  it('host_rejects_missing_export', () => {
    const folder = moduleFolder('missing', tsManifest([{ name: 'a', export: 'absent' }]), 'export const present = () => 1;\n');
    const r = spawnSync(process.execPath, [host, folder], { env: {}, input: '', encoding: 'utf8', timeout: 10_000 });
    expect(r.status).not.toBe(0);
    expect(r.stderr).toContain('absent');
  });

  it('host_rejects_entry_outside_folder', () => {
    const folder = moduleFolder('escape', { ...tsManifest([{ name: 'a', export: 'a' }]), entry: '../hello/index.mjs' }, '');
    const r = spawnSync(process.execPath, [host, folder], { env: {}, input: '', encoding: 'utf8', timeout: 10_000 });
    expect(r.status).not.toBe(0);
  });

  it('thrown_error_becomes_is_error', async () => {
    const c = await connect(HELLO);
    const r = await c.call('boom', {}, { signal: signal(), timeoutMs: 5_000 });
    expect(r.isError).toBe(true);
    expect(r.text.startsWith('boom: xxx')).toBe(true);
    expect(r.text.length).toBeLessThanOrEqual(500);
  });

  it('host_env_is_empty_of_brain_vars', async () => {
    process.env.IFA_BRAIN_SENTINEL = 'brain-only';
    try {
      const manifest = JSON.parse(fs.readFileSync(path.join(HELLO, 'module.json'), 'utf8')) as ReturnType<typeof tsManifest>;
      // Installed: the code is copied into `<modules>/hello/code`.
      const code = path.join(dir, 'modules', 'hello', 'code');
      fs.cpSync(HELLO, code, { recursive: true });
      const m: InstalledModule = {
        id: 'hello',
        kind: 'ts',
        name: 'Hello',
        version: '1.0.0',
        config: { kind: 'ts', slug: 'hello', name: 'Hello', folder: code },
        manifest: {
          id: 'hello',
          name: 'Hello',
          version: '1.0.0',
          kind: 'ts',
          permissions: { network: 'none', read: [], write: [] },
          tools: manifest.tools.map((t) => ({
            name: t.name,
            exposedName: `mod_hello_${t.name}`,
            description: t.description,
            risk: 'read',
            inputSchema: t.input,
            timeoutMs: 30_000,
            hash: toolHash({ name: t.name, description: t.description, inputSchema: t.input }),
          })),
        } satisfies ModuleManifest,
        sourcePolicy: 'online',
        enabled: true,
        status: 'ok',
      };
      const launch = supervisedOf(m, os.homedir(), host);
      expect(launch).toMatchObject({ kind: 'ts', launch: { command: process.execPath, args: [host, code], code: true } });
      expect((launch as { launch: { readPaths: string[] } }).launch.readPaths).not.toContain(code);
      const sup = new ModuleSupervisor({
        modules: { get: () => launch, update: () => {} },
        secrets: { get: async () => null },
        proxy: null,
        dirs: { modules: path.join(dir, 'modules'), ifaData: [path.join(dir, 'data')] },
        now: () => Date.now(),
        reloadTools: () => {},
        notice: () => {},
        deniedPaths: () => [],
        spawn: plainSpawn,
      });
      fs.mkdirSync(path.join(dir, 'modules'), { recursive: true });
      open.push(sup);
      const r = await (await sup.connection('hello')).call('env_names', {}, { signal: signal(), timeoutMs: 5_000 });
      const names = JSON.parse(r.text) as string[];
      expect(names).not.toContain('IFA_BRAIN_SENTINEL');
      // Only what `moduleEnv` builds (plus what Node itself may add).
      for (const n of names) expect(['PATH', 'HOME', 'TMPDIR', 'LANG', '__CF_USER_TEXT_ENCODING']).toContain(n);
      // The module replaced its code folder with a link elsewhere: not started again.
      await sup.stopAll();
      const elsewhere = path.join(dir, 'elsewhere');
      fs.renameSync(code, elsewhere);
      fs.symlinkSync(elsewhere, code);
      await expect(sup.connection('hello')).rejects.toMatchObject({ code: 'module_unavailable' });
      fs.unlinkSync(code);
      await expect(sup.connection('hello')).rejects.toMatchObject({ code: 'module_unavailable' });
    } finally {
      delete process.env.IFA_BRAIN_SENTINEL;
    }
  });

  it('module_children_stopped_with_module', async () => {
    const folder = moduleFolder(
      'children',
      tsManifest([{ name: 'fork', export: 'fork' }]),
      "import { spawn } from 'node:child_process';\nexport const fork = () => String(spawn('/bin/sleep', ['30'], { stdio: 'ignore' }).pid);\n",
    );
    const c = await connect(folder);
    const pid = Number((await c.call('fork', {}, { signal: signal(), timeoutMs: 5_000 })).text);
    expect(pid).toBeGreaterThan(0);
    expect(() => process.kill(pid, 0)).not.toThrow();
    await c.close();
    open.splice(open.indexOf(c), 1);
    await expect.poll(() => {
      try {
        process.kill(pid, 0);
        return 'alive';
      } catch {
        return 'gone';
      }
    }).toBe('gone');
  });
});
