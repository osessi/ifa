import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach } from 'vitest';

export const KEY_A = 'a'.repeat(64);
export const KEY_B = 'b'.repeat(64);

/** Registers a per-test temp dir that is removed after each test. */
export function useTempDir(): () => string {
  const dirs: string[] = [];
  afterEach(() => {
    for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
  });
  return () => {
    const d = mkdtempSync(join(tmpdir(), 'ifa-brain-test-'));
    dirs.push(d);
    return d;
  };
}
