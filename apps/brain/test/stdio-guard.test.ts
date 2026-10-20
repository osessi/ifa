import { afterEach, describe, expect, it, vi } from 'vitest';
import { redirectConsoleToStderr } from '../src/stdio-guard.js';
import { clearKnownSecrets, registerSecret } from '../src/log/redact.js';

const METHODS = ['log', 'info', 'debug', 'warn', 'error', 'trace'] as const;

describe('redirectConsoleToStderr', () => {
  const original = Object.fromEntries(METHODS.map((m) => [m, console[m]]));
  afterEach(() => {
    Object.assign(console, original);
    clearKnownSecrets();
    vi.restoreAllMocks();
  });

  it('sends console.log/info/debug to stderr and nothing to stdout', () => {
    const out = vi.spyOn(process.stdout, 'write').mockReturnValue(true);
    const err = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
    redirectConsoleToStderr();
    console.log('a', 1);
    console.info('b');
    console.debug({ c: 2 });
    expect(out).not.toHaveBeenCalled();
    expect(err.mock.calls.map((c) => c[0])).toEqual(['a 1\n', 'b\n', '{ c: 2 }\n']);
  });

  it('masks secrets on every console method, warn and error included', () => {
    const key = 'zq9-not-a-recognizable-key';
    registerSecret(key);
    const out = vi.spyOn(process.stdout, 'write').mockReturnValue(true);
    const err = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
    redirectConsoleToStderr();
    for (const m of METHODS) {
      console[m](`${m} key=${key}`, { headers: 'Authorization: Bearer sk-abcdefghijklmnop1234' });
    }
    console.error(new Error(`401 bad key ${key}`));
    expect(out).not.toHaveBeenCalled();
    const printed = err.mock.calls.map((c) => String(c[0])).join('');
    for (const m of METHODS) expect(printed).toContain(`${m} key=[secret]`);
    expect(printed).toContain('401 bad key [secret]');
    expect(printed).not.toContain(key);
    expect(printed).not.toContain('sk-abcdefghijklmnop1234');
  });
});
