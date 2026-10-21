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

  it('profile_writes_only_module_dirs', () => {
    const p = seatbeltProfile({ ...base, writePaths: ['/granted/out'] });
    const writes = p.split('\n').filter((l) => l.includes('file-write'));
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
});

describe.skipIf(process.platform === 'darwin')('sandboxedSpawn off macOS', () => {
  it('refuses with unsupported', () => {
    expect(() => sandboxedSpawn('/bin/true', [], { profile: '', env: {}, cwd: '/' })).toThrow(
      expect.objectContaining({ code: 'unsupported' }),
    );
  });
});
