import { describe, expect, it } from 'vitest';
import { moduleEnv, sandboxedSpawn, seatbeltProfile } from '../src/modules/sandbox.js';

const base = {
  moduleDir: '/mods/alpha',
  tmpDir: '/tmpx/alpha',
  runtimeReads: ['/rt/node'],
  readPaths: [] as string[],
  writePaths: [] as string[],
  deniedReads: ['/data/ifa', '/mods/beta', '/home/u/.ssh'],
  proxyPort: null as number | null,
};

describe('seatbeltProfile', () => {
  it('profile_denies_ifa_data_read', () => {
    const p = seatbeltProfile(base);
    expect(p.startsWith('(version 1)\n(deny default)')).toBe(true);
    const deny = p.indexOf('(deny file-read* (subpath "/data/ifa")');
    expect(deny).toBeGreaterThan(-1);
    // Last match wins in SBPL: the denial must come after every read allowance.
    expect(deny).toBeGreaterThan(p.lastIndexOf('(allow file-read*'));
    expect(p).toContain('(subpath "/mods/beta")');
    expect(p).toContain('(subpath "/rt/node")');
    expect(p).toContain('(subpath "/System")');
  });

  it('grant inside a denied folder is re-allowed after the denial, grant containing one is refused', () => {
    const p = seatbeltProfile({ ...base, readPaths: ['/home/u/Documents/proj'], deniedReads: ['/home/u/Documents'] });
    const deny = p.indexOf('(deny file-read* (subpath "/home/u/Documents"))');
    expect(deny).toBeGreaterThan(-1);
    expect(p.lastIndexOf('(allow file-read* (subpath "/home/u/Documents/proj"))')).toBeGreaterThan(deny);
    expect(() => seatbeltProfile({ ...base, readPaths: ['/data'] })).toThrow();
    expect(() => seatbeltProfile({ ...base, writePaths: ['/home/u'] })).toThrow();
  });

  it('protected folders are denied for writes too, and module folders never touch them', () => {
    const p = seatbeltProfile(base);
    const readDeny = p.indexOf('(deny file-read* (subpath "/data/ifa"))');
    const writeDeny = p.indexOf('(deny file-write* (subpath "/data/ifa"))');
    expect(writeDeny).toBeGreaterThan(-1);
    expect(writeDeny).toBeGreaterThan(p.lastIndexOf('(allow file-write*'));
    expect(readDeny).toBeGreaterThan(-1);
    for (const bad of [
      { moduleDir: '/data/ifa' },
      { moduleDir: '/data/ifa/mods/alpha' },
      { moduleDir: '/data' },
      { tmpDir: '/mods/beta' },
      { tmpDir: '/mods/beta/tmp' },
      { tmpDir: '/mods' },
      { writePaths: ['/data/ifa'] },
      { readPaths: ['/data/ifa'] },
    ]) {
      expect(() => seatbeltProfile({ ...base, ...bad }), JSON.stringify(bad)).toThrow();
    }
  });

  it('owner-approved write grant inside a protected folder is re-allowed for read and write', () => {
    const p = seatbeltProfile({ ...base, writePaths: ['/home/u/Documents/proj'], deniedReads: ['/home/u/Documents'] });
    const deny = p.indexOf('(deny file-write* (subpath "/home/u/Documents"))');
    expect(deny).toBeGreaterThan(-1);
    expect(p.lastIndexOf('(allow file-read* (subpath "/home/u/Documents/proj"))')).toBeGreaterThan(deny);
    expect(p.lastIndexOf('(allow file-write* (subpath "/home/u/Documents/proj"))')).toBeGreaterThan(deny);
  });

  it('keychains, ssh and gpg keys, browser profiles and mail are never re-granted', () => {
    for (const g of [
      '/home/u/Library/Keychains/x',
      '/home/u/.ssh/keys',
      '/home/u/.gnupg/private',
      '/home/u/Library/Application Support/Google/Chrome/Default',
      '/home/u/Library/Application Support/BraveSoftware/Brave-Browser',
      '/home/u/Library/Application Support/Firefox/Profiles',
      '/home/u/Library/Safari',
      '/home/u/Library/Mail/V10',
      '/home/u/Library/Messages',
    ]) {
      const deniedReads = ['/home/u/Library', '/home/u/.ssh', '/home/u/.gnupg'];
      expect(() => seatbeltProfile({ ...base, deniedReads, readPaths: [g] }), g).toThrow();
      expect(() => seatbeltProfile({ ...base, deniedReads, writePaths: [g] }), g).toThrow();
    }
  });

  it('never-granted locations stay denied under a broader owner grant', () => {
    const p = seatbeltProfile({
      ...base,
      deniedReads: ['/home/u/Library'],
      writePaths: ['/home/u/Library/Application Support'],
    });
    const regrant = p.lastIndexOf('(allow file-write* (subpath "/home/u/Library/Application Support"))');
    const chrome = p.indexOf('(deny file-read* file-write* (regex #"/Library/Application Support/Google/Chrome(/|$)"))');
    const keychains = p.indexOf('(deny file-read* file-write* (regex #"/Library/Keychains(/|$)"))');
    const ssh = p.indexOf('(deny file-read* file-write* (regex #"/\\.ssh(/|$)"))');
    expect(regrant).toBeGreaterThan(-1);
    for (const i of [chrome, keychains, ssh]) expect(i).toBeGreaterThan(regrant);
  });

  it('system reads skip Homebrew user data', () => {
    const p = seatbeltProfile(base);
    for (const whole of ['/usr', '/usr/local', '/opt/homebrew']) expect(p).not.toContain(`(subpath "${whole}")`);
    for (const prefix of ['/usr/local', '/opt/homebrew']) {
      for (const d of ['bin', 'lib', 'opt', 'Cellar', 'share']) expect(p).toContain(`(subpath "${prefix}/${d}")`);
      for (const d of ['var', 'etc']) {
        expect(p.indexOf(`(deny file-read* (subpath "${prefix}/${d}"))`)).toBeGreaterThan(p.lastIndexOf('(allow file-read*'));
      }
    }
  });

  it('profile_writes_only_module_dirs', () => {
    const p = seatbeltProfile({ ...base, writePaths: ['/granted/out'] });
    const writes = p.split('\n').filter((l) => l.startsWith('(allow file-write'));
    expect(writes).toEqual([
      '(allow file-write* (subpath "/mods/alpha") (subpath "/tmpx/alpha") (subpath "/granted/out") (literal "/dev/null"))',
    ]);
  });

  it('no_network_rule_without_proxy', () => {
    expect(seatbeltProfile(base)).not.toContain('network');
    const p = seatbeltProfile({ ...base, proxyPort: 4321 });
    expect(p.split('\n').filter((l) => l.includes('network'))).toEqual([
      '(allow network-outbound (remote ip "localhost:4321"))',
    ]);
    expect(() => seatbeltProfile({ ...base, proxyPort: 0 })).toThrow();
    expect(() => seatbeltProfile({ ...base, proxyPort: 70000 })).toThrow();
  });

  it('paths_escaped_and_absolute_only', () => {
    const p = seatbeltProfile({ ...base, readPaths: ['/x/a"b\\c'] });
    expect(p).toContain('(subpath "/x/a\\"b\\\\c")');
    for (const bad of ['a"b', '../x', '/a/../b', '/a//b', '/a/', '/a/./b', '', '/a\nb']) {
      expect(() => seatbeltProfile({ ...base, readPaths: [bad] }), JSON.stringify(bad)).toThrow();
    }
    expect(() => seatbeltProfile({ ...base, moduleDir: 'rel' })).toThrow();
    expect(() => seatbeltProfile({ ...base, deniedReads: ['~/.ssh'] })).toThrow();
  });
});

describe('moduleEnv', () => {
  it('env_never_inherits_process_env', () => {
    process.env.IFA_SANDBOX_SENTINEL = 'leak';
    try {
      const env = moduleEnv({ moduleDir: '/m', tmpDir: '/t', proxy: null, declared: { MODE: 'x' }, secrets: {} });
      expect(env.IFA_SANDBOX_SENTINEL).toBeUndefined();
      expect(env).toEqual({
        PATH: '/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin',
        HOME: '/m/home',
        TMPDIR: '/t',
        LANG: 'en_US.UTF-8',
        MODE: 'x',
      });
    } finally {
      delete process.env.IFA_SANDBOX_SENTINEL;
    }
  });

  it('proxy variables only when network is allowed, secrets win', () => {
    const env = moduleEnv({
      moduleDir: '/m',
      tmpDir: '/t',
      proxy: { port: 4321, token: 'tok' },
      declared: { REGION: 'eu' },
      secrets: { API_KEY: 's3cret' },
    });
    expect(env.HTTPS_PROXY).toBe('http://ifa:tok@127.0.0.1:4321');
    expect(env.HTTP_PROXY).toBe(env.HTTPS_PROXY);
    expect(env.ALL_PROXY).toBe(env.HTTPS_PROXY);
    expect(env.NO_PROXY).toBe('');
    expect(env.API_KEY).toBe('s3cret');
    expect(env.REGION).toBe('eu');
  });

  it('secret_and_declared_name_clash_rejected', () => {
    expect(() =>
      moduleEnv({ moduleDir: '/m', tmpDir: '/t', proxy: null, declared: { API_KEY: 'x' }, secrets: { API_KEY: 'y' } }),
    ).toThrow();
  });
  it('module variables cannot override the fixed ones', () => {
    const o = { moduleDir: '/m', tmpDir: '/t', proxy: { port: 4321, token: 'tok' } };
    for (const k of ['PATH', 'HOME', 'TMPDIR', 'HTTP_PROXY', 'https_proxy', 'ALL_PROXY', 'NO_PROXY', 'no_proxy']) {
      expect(() => moduleEnv({ ...o, declared: { [k]: 'x' }, secrets: {} }), k).toThrow();
      expect(() => moduleEnv({ ...o, declared: {}, secrets: { [k]: 'x' } }), k).toThrow();
    }
  });
});

describe.skipIf(process.platform === 'darwin')('sandboxedSpawn off macOS', () => {
  it('refuses with unsupported', () => {
    expect(() => sandboxedSpawn('/bin/true', [], { profile: '', env: {}, cwd: '/' })).toThrow(
      expect.objectContaining({ code: 'unsupported' }),
    );
  });
});
