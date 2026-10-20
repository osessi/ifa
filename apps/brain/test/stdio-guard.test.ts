import { afterEach, describe, expect, it, vi } from 'vitest';
import { redirectConsoleToStderr } from '../src/stdio-guard.js';
import { clearKnownSecrets, registerSecret } from '../src/log/redact.js';

const KEY = 'zq9-not-a-recognizable-key';
const BEARER = 'Authorization: Bearer sk-abcdefghijklmnop1234';

/** Chaque méthode de la console qui imprime, appelée avec un secret. */
const PRINTING_CALLS: Record<string, () => void> = {
  log: () => console.log(`log key=${KEY}`, { headers: BEARER }),
  info: () => console.info(`info key=${KEY}`, { headers: BEARER }),
  debug: () => console.debug(`debug key=${KEY}`, { headers: BEARER }),
  warn: () => console.warn(`warn key=${KEY}`, { headers: BEARER }),
  error: () => console.error(`error key=${KEY}`, { headers: BEARER }),
  trace: () => console.trace(`trace key=${KEY}`, { headers: BEARER }),
  dir: () => console.dir({ dir: `key=${KEY}`, headers: BEARER }, { depth: 3 }),
  dirxml: () => console.dirxml(`dirxml key=${KEY}`, { headers: BEARER }),
  table: () => console.table([{ table: `key=${KEY}`, headers: BEARER }]),
  group: () => console.group(`group key=${KEY}`),
  groupCollapsed: () => console.groupCollapsed(`groupCollapsed key=${KEY}`),
  count: () => console.count(`count key=${KEY}`),
  timeLog: () => {
    console.time(`time key=${KEY}`);
    console.timeLog(`time key=${KEY}`, BEARER);
  },
  timeEnd: () => {
    console.time(`end key=${KEY}`);
    console.timeEnd(`end key=${KEY}`);
  },
  assert: () => console.assert(false, `assert key=${KEY}`, BEARER),
};

describe('redirectConsoleToStderr', () => {
  const original = { ...console };
  for (const name of Object.keys(console) as (keyof Console)[]) {
    (original as Record<string, unknown>)[name] = console[name];
  }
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

  for (const [name, call] of Object.entries(PRINTING_CALLS)) {
    it(`console.${name} goes to stderr, masked, never to stdout`, () => {
      registerSecret(KEY);
      const out = vi.spyOn(process.stdout, 'write').mockReturnValue(true);
      const err = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
      redirectConsoleToStderr();
      call();
      console.groupEnd();
      expect(out).not.toHaveBeenCalled();
      const printed = err.mock.calls.map((c) => String(c[0])).join('');
      expect(printed).toContain('[secret]');
      expect(printed).not.toContain(KEY);
      expect(printed).not.toContain('sk-abcdefghijklmnop1234');
    });
  }

  it('masks an Error passed to console.error', () => {
    registerSecret(KEY);
    const err = vi.spyOn(process.stderr, 'write').mockReturnValue(true);
    redirectConsoleToStderr();
    console.error(new Error(`401 bad key ${KEY}`));
    const printed = err.mock.calls.map((c) => String(c[0])).join('');
    expect(printed).toContain('401 bad key [secret]');
    expect(printed).not.toContain(KEY);
  });
});
