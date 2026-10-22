import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { EgressProxy } from '../src/modules/proxy.js';
import { moduleEnv, sandboxedSpawn, seatbeltProfile } from '../src/modules/sandbox.js';

// Real /usr/bin/sandbox-exec on throwaway temp dirs only: no TCC folder is touched, no prompt.
describe.skipIf(process.platform !== 'darwin')('sandbox under Seatbelt (macOS)', () => {
  const node = fs.realpathSync(process.execPath);
  const runtime = path.dirname(path.dirname(node));
  let root: string;
  let moduleDir: string;
  let tmpDir: string;
  let ifaData: string;
  let outside: string;

  beforeAll(() => {
    // Seatbelt matches resolved paths (/var -> /private/var).
    root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'ifa-sbx-')));
    moduleDir = path.join(root, 'modules', 'alpha');
    tmpDir = path.join(root, 'tmp-alpha');
    ifaData = path.join(root, 'ifa-data');
    outside = path.join(root, 'outside');
    for (const d of [moduleDir, path.join(moduleDir, 'home'), tmpDir, ifaData, outside]) fs.mkdirSync(d, { recursive: true });
    fs.writeFileSync(path.join(ifaData, 'secret.db'), 'private');
  });
  afterAll(() => fs.rmSync(root, { recursive: true, force: true }));

  function run(
    script: string,
    o: { deniedReads?: string[]; runtimeReads?: string[]; writePaths?: string[]; readOnly?: string[]; proxy?: { port: number; token: string } } = {},
  ) {
    const profile = seatbeltProfile({
      moduleDir,
      tmpDir,
      runtimeReads: o.runtimeReads ?? [runtime],
      readPaths: [],
      writePaths: o.writePaths ?? [],
      deniedReads: o.deniedReads ?? [],
      proxyPort: o.proxy?.port ?? null,
      ...(o.readOnly ? { readOnly: o.readOnly } : {}),
    });
    const env = moduleEnv({ moduleDir, tmpDir, proxy: o.proxy ?? null, declared: {}, secrets: {} });
    const child = sandboxedSpawn(node, ['-e', script], { profile, env, cwd: moduleDir });
    return new Promise<{ code: number | null; out: string }>((resolve) => {
      let out = '';
      child.stdout.on('data', (d) => (out += d));
      child.stderr.on('data', (d) => (out += d));
      child.on('close', (code) => resolve({ code, out: out.trim() }));
    });
  }

  it('node_runs_under_profile', async () => {
    const r = await run(`require('fs').writeFileSync('ok.txt', 'x'); console.log('ok', process.env.HOME)`);
    expect(r).toEqual({ code: 0, out: `ok ${path.join(moduleDir, 'home')}` });
  });

  it('read_of_denied_temp_dir_fails', async () => {
    const script = `try { require('fs').readFileSync(${JSON.stringify(path.join(ifaData, 'secret.db'))}, 'utf8'); console.log('read') } catch (e) { console.log(e.code) }`;
    // Control: the folder is readable when a broad runtime read covers it and nothing re-denies it.
    expect((await run(script, { runtimeReads: [runtime, root] })).out).toBe('read');
    expect((await run(script, { runtimeReads: [runtime, root], deniedReads: [ifaData] })).out).toBe('EPERM');
  });

  it('write_into_denied_dir_fails', async () => {
    const proj = path.join(ifaData, 'proj');
    fs.mkdirSync(proj, { recursive: true });
    fs.writeFileSync(path.join(proj, 'p.txt'), 'proj');
    const j = JSON.stringify;
    const attempt = (label: string, code: string) =>
      `try { ${code}; console.log(${j(label)}, 'ok') } catch (e) { console.log(${j(label)}, e.code) }`;
    const script = [
      `const fs = require('fs');`,
      attempt('write', `fs.writeFileSync(${j(path.join(ifaData, 'w'))}, 'x')`),
      attempt('move-out', `fs.renameSync(${j(path.join(ifaData, 'secret.db'))}, ${j(path.join(moduleDir, 's'))})`),
      // The owner's nested grant is readable and writable, not a write-only half-grant.
      attempt('granted-read', `fs.readFileSync(${j(path.join(proj, 'p.txt'))})`),
      attempt('granted-write', `fs.writeFileSync(${j(path.join(proj, 'q.txt'))}, 'x')`),
    ].join('\n');
    const r = await run(script, { runtimeReads: [runtime, root], deniedReads: [ifaData], writePaths: [proj] });
    expect(r.out).toBe('write EPERM\nmove-out EPERM\ngranted-read ok\ngranted-write ok');
    expect(fs.existsSync(path.join(ifaData, 'secret.db'))).toBe(true);
  });

  it('ts_code_dir_read_only', async () => {
    const code = path.join(moduleDir, 'code');
    fs.mkdirSync(code, { recursive: true });
    fs.writeFileSync(path.join(code, 'index.mjs'), 'export {}');
    const j = JSON.stringify;
    const attempt = (label: string, c: string) => `try { ${c}; console.log(${j(label)}, 'ok') } catch (e) { console.log(${j(label)}, e.code) }`;
    const script = [
      `const fs = require('fs');`,
      attempt('read', `fs.readFileSync(${j(path.join(code, 'index.mjs'))})`),
      attempt('write', `fs.writeFileSync(${j(path.join(code, 'index.mjs'))}, 'evil')`),
      attempt('create', `fs.writeFileSync(${j(path.join(code, 'new.mjs'))}, 'x')`),
      attempt('unlink', `fs.unlinkSync(${j(path.join(code, 'index.mjs'))})`),
      attempt('rename', `fs.renameSync(${j(code)}, ${j(path.join(moduleDir, 'old'))})`),
      attempt('own-folder', `fs.writeFileSync(${j(path.join(moduleDir, 'data.txt'))}, 'x')`),
    ].join('\n');
    const r = await run(script, { readOnly: [code] });
    expect(r.out).toBe('read ok\nwrite EPERM\ncreate EPERM\nunlink EPERM\nrename EPERM\nown-folder ok');
    expect(fs.readFileSync(path.join(code, 'index.mjs'), 'utf8')).toBe('export {}');
  });

  it('homebrew_user_data_unreadable', async () => {
    // Read-only listing of system folders (no TCC folder); a prefix absent on this Mac reports ENOENT.
    const dirs = ['/usr/local/var', '/usr/local/etc', '/opt/homebrew/var', '/opt/homebrew/etc'];
    const r = await run(
      `for (const d of ${JSON.stringify(dirs)}) {` +
        `try { require('fs').readdirSync(d); console.log(d, 'listed') } catch (e) { console.log(d, e.code) } }`,
    );
    expect(r.out.split('\n')).toEqual(dirs.map((d) => `${d} ${fs.existsSync(d) ? 'EPERM' : 'ENOENT'}`));
  });

  it('write_outside_module_dir_fails', async () => {
    const r = await run(
      `const fs = require('fs'); fs.writeFileSync(${JSON.stringify(path.join(tmpDir, 'a'))}, 'x');` +
        `try { fs.writeFileSync(${JSON.stringify(path.join(outside, 'b'))}, 'x'); console.log('wrote') } catch (e) { console.log(e.code) }`,
    );
    expect(r.out).toBe('EPERM');
    expect(fs.existsSync(path.join(outside, 'b'))).toBe(false);
    expect(fs.existsSync(path.join(tmpDir, 'a'))).toBe(true);
  });

  it('git_hooks_and_envrc_unwritable_under_a_write_grant', async () => {
    const repo = path.join(outside, 'repo');
    fs.mkdirSync(path.join(repo, '.git', 'hooks'), { recursive: true });
    const j = JSON.stringify;
    const attempt = (label: string, file: string) =>
      `try { fs.writeFileSync(${j(path.join(repo, file))}, 'x'); console.log(${j(label)}, 'ok') } catch (e) { console.log(${j(label)}, e.code) }`;
    fs.mkdirSync(path.join(repo, '.git', 'info'), { recursive: true });
    const script = [
      `const fs = require('fs');`,
      attempt('file', 'notes.txt'),
      attempt('hook', '.git/hooks/pre-commit'),
      attempt('hook-case', '.GIT/hooks/pre-commit'),
      attempt('config', '.git/config'),
      attempt('attributes', '.git/info/attributes'),
      attempt('envrc', '.envrc'),
      attempt('husky-case', '.Husky'),
      // Replacing the whole folder: a new one moved onto `.git`, or a `.git` made in a new repo.
      `fs.mkdirSync(${j(path.join(repo, 'fake'))}); try { fs.renameSync(${j(path.join(repo, 'fake'))}, ${j(path.join(repo, 'sub', '.git'))}); console.log('rename ok') } catch (e) { console.log('rename', e.code) }`,
      `try { fs.mkdirSync(${j(path.join(repo, 'other', '.git'))}, { recursive: true }); console.log('mkdir ok') } catch (e) { console.log('mkdir', e.code) }`,
    ].join('\n');
    fs.mkdirSync(path.join(repo, 'sub'));
    const r = await run(script, { writePaths: [outside] });
    expect(r.out.split('\n')).toEqual(['file ok', 'hook EPERM', 'hook-case EPERM', 'config EPERM', 'attributes EPERM', 'envrc EPERM', 'husky-case EPERM', 'rename EPERM', 'mkdir EPERM']);
  });

  it('bare_git_repo_cannot_be_made_under_a_write_grant', async () => {
    const dir = path.join(outside, 'bare');
    fs.mkdirSync(dir, { recursive: true });
    const j = JSON.stringify;
    const attempt = (label: string, code: string) => `try { ${code}; console.log(${j(label)}, 'ok') } catch (e) { console.log(${j(label)}, e.code) }`;
    const script = [
      `const fs = require('fs');`,
      attempt('head', `fs.writeFileSync(${j(path.join(dir, 'HEAD'))}, 'ref: refs/heads/main')`),
      attempt('head-case', `fs.writeFileSync(${j(path.join(dir, 'head'))}, 'x')`),
      attempt('packed', `fs.writeFileSync(${j(path.join(dir, 'packed-refs'))}, 'x')`),
      attempt('objects', `fs.mkdirSync(${j(path.join(dir, 'objects'))})`),
      attempt('refs', `fs.mkdirSync(${j(path.join(dir, 'Refs'))})`),
      attempt('config', `fs.writeFileSync(${j(path.join(dir, 'config'))}, 'x')`),
      // Nor in the module's own folders (a link could point at one there).
      attempt('own-head', `fs.writeFileSync(${j(path.join(moduleDir, 'HEAD'))}, 'x')`),
      attempt('own-refs', `fs.mkdirSync(${j(path.join(moduleDir, 'home', 'refs'))})`),
      attempt('tmp-objects', `fs.mkdirSync(${j(path.join(tmpDir, 'objects'))})`),
      attempt('own-file', `fs.writeFileSync(${j(path.join(moduleDir, 'notes.txt'))}, 'x')`),
    ].join('\n');
    const r = await run(script, { writePaths: [outside] });
    expect(r.out.split('\n')).toEqual(['head EPERM', 'head-case EPERM', 'packed EPERM', 'objects EPERM', 'refs EPERM', 'config ok', 'own-head EPERM', 'own-refs EPERM', 'tmp-objects EPERM', 'own-file ok']);
  });

  it('no_symlink_made_or_moved_into_a_write_grant', async () => {
    const dir = path.join(outside, 'links');
    fs.mkdirSync(dir, { recursive: true });
    const j = JSON.stringify;
    const attempt = (label: string, code: string) => `try { ${code}; console.log(${j(label)}, 'ok') } catch (e) { console.log(${j(label)}, e.code) }`;
    const script = [
      `const fs = require('fs');`,
      attempt('symlink', `fs.symlinkSync('/etc/hosts', ${j(path.join(dir, 'l'))})`),
      attempt('own-symlink', `fs.symlinkSync('/etc/hosts', ${j(path.join(moduleDir, 'l'))})`),
      attempt('move-in', `fs.renameSync(${j(path.join(moduleDir, 'l'))}, ${j(path.join(dir, 'm'))})`),
      attempt('file', `fs.writeFileSync(${j(path.join(dir, 'f.txt'))}, 'x')`),
    ].join('\n');
    const r = await run(script, { writePaths: [outside] });
    expect(r.out.split('\n')).toEqual(['symlink EPERM', 'own-symlink ok', 'move-in EPERM', 'file ok']);
  });

  it('module_own_home_keeps_its_npm_config', async () => {
    const npmrc = path.join(moduleDir, 'home', '.npmrc');
    fs.writeFileSync(npmrc, 'fund=false\n');
    const r = await run(`try { console.log(require('fs').readFileSync(${JSON.stringify(npmrc)}, 'utf8').trim()) } catch (e) { console.log(e.code) }`);
    expect(r.out).toBe('fund=false');
  });

  it.skipIf(!fs.existsSync(path.join(path.dirname(path.dirname(fs.realpathSync(process.execPath))), 'lib/node_modules/npm/bin/npx-cli.js')))('npx_version_runs_under_profile', async () => {
    const cli = path.join(runtime, 'lib/node_modules/npm/bin/npx-cli.js');
    const r = await run(`console.log(require('child_process').execFileSync(process.execPath, [${JSON.stringify(cli)}, '--version'], { encoding: 'utf8' }).trim())`);
    expect(r).toMatchObject({ code: 0, out: expect.stringMatching(/^\d+\.\d+\.\d+$/) });
  });

  it.skipIf(!fs.existsSync(path.join(path.dirname(path.dirname(fs.realpathSync(process.execPath))), 'lib/node_modules/npm/bin/npx-cli.js')))('npx_package_with_a_bin_starts_under_profile', async () => {
    // Offline, from a local tarball: npm links node_modules/.bin in the module's own folder (why links stay allowed there).
    const pkg = path.join(root, 'pkg');
    fs.mkdirSync(pkg, { recursive: true });
    fs.writeFileSync(path.join(pkg, 'package.json'), JSON.stringify({ name: 'ifa-fake-mcp', version: '1.0.0', bin: { 'ifa-fake-mcp': 'bin.js' } }));
    fs.writeFileSync(path.join(pkg, 'bin.js'), '#!/usr/bin/env node\nconsole.log("fake mcp started");\n', { mode: 0o755 });
    const npmCli = path.join(runtime, 'lib/node_modules/npm/bin/npm-cli.js');
    const { execFileSync } = await import('node:child_process');
    execFileSync(process.execPath, [npmCli, 'pack', '--pack-destination', moduleDir], { cwd: pkg, stdio: 'ignore' });
    const tgz = path.join(moduleDir, 'ifa-fake-mcp-1.0.0.tgz');
    const cli = path.join(runtime, 'lib/node_modules/npm/bin/npx-cli.js');
    const j = JSON.stringify;
    const r = await run(
      `const env = { ...process.env, PATH: ${j(path.join(runtime, 'bin'))} + ':/usr/bin:/bin' };` +
        `console.log(require('child_process').execFileSync(process.execPath, [${j(cli)}, '--yes', '--offline', '--package=' + ${j(tgz)}, 'ifa-fake-mcp'], { encoding: 'utf8', env, stdio: ['ignore', 'pipe', 'ignore'] }).trim())`,
    );
    expect(r).toMatchObject({ code: 0, out: 'fake mcp started' });
  });

  it('direct_network_fails_proxy_works', async () => {
    const upstream = net.createServer((s) => s.on('data', (d) => s.end(`echo:${d}`)));
    await new Promise<void>((r) => upstream.listen(0, '127.0.0.1', r));
    const upstreamPort = (upstream.address() as net.AddressInfo).port;
    const proxy = new EgressProxy({
      resolve: async () => ['93.184.216.34'],
      connect: () => net.connect(upstreamPort, '127.0.0.1'),
    });
    const port = await proxy.start();
    proxy.allow('tok', { hosts: ['api.example.com'] });
    try {
      const script = `
        const net = require('net');
        const direct = net.connect(${upstreamPort}, '127.0.0.1');
        direct.on('connect', () => { console.log('direct-connected'); process.exit(1) });
        direct.on('error', (e) => {
          console.log('direct', e.code);
          const p = net.connect(${port}, '127.0.0.1');
          let buf = '';
          p.on('data', (d) => {
            buf += d;
            if (buf.startsWith('HTTP/1.1 200') && buf.includes('\\r\\n\\r\\n') && !p.sent) { p.sent = true; p.write('ping'); }
            if (buf.includes('echo:ping')) { console.log('proxy ok'); p.destroy(); }
          });
          p.write('CONNECT api.example.com:443 HTTP/1.1\\r\\nProxy-Authorization: Basic ' + Buffer.from('ifa:tok').toString('base64') + '\\r\\n\\r\\n');
        });`;
      const r = await run(script, { proxy: { port, token: 'tok' } });
      expect(r.out).toBe('direct EPERM\nproxy ok');
    } finally {
      await proxy.close();
      await new Promise((r) => upstream.close(r));
    }
  });
});
