import { afterEach, describe, expect, it, vi } from 'vitest';
import { redirectConsoleToStderr } from '../src/stdio-guard.js';

describe('redirectConsoleToStderr', () => {
  const original = { log: console.log, info: console.info, debug: console.debug };
  afterEach(() => {
    Object.assign(console, original);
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
    expect(err.mock.calls.map((c) => c[0])).toEqual(['a 1\n', 'b\n', "{ c: 2 }\n"]);
  });
});
