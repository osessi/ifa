import { existsSync, readFileSync, realpathSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const ALLOWED = new Set(['MIT', 'ISC', 'BSD-2-Clause', 'BSD-3-Clause', 'Apache-2.0', 'Zlib', '0BSD']);
const APP = fileURLToPath(new URL('..', import.meta.url));

type Pkg = { name: string; version?: string; license?: string | { type: string }; licenses?: { type: string }[]; dependencies?: Record<string, string>; optionalDependencies?: Record<string, string> };

/** Node resolution from `from`: the nearest `node_modules/<name>` up the tree (pnpm links siblings there). */
function resolve(from: string, name: string): string | null {
  for (let dir = from; ; dir = dirname(dir)) {
    const p = join(dir, 'node_modules', name);
    if (existsSync(join(p, 'package.json'))) return realpathSync(p);
    if (dirname(dir) === dir) return null;
  }
}

const licenseOf = (p: Pkg) => (typeof p.license === 'string' ? p.license : (p.license?.type ?? p.licenses?.map((l) => l.type).join(' OR ') ?? ''));

/** An SPDX expression passes when one side of an OR passes, and every side of an AND. */
function permissive(expr: string): boolean {
  const e = expr.replace(/[()]/g, '').trim();
  if (e.includes(' OR ')) return e.split(' OR ').some(permissive);
  if (e.includes(' AND ')) return e.split(' AND ').every(permissive);
  return ALLOWED.has(e);
}

describe('production dependencies', () => {
  it('licenses_are_permissive', () => {
    const seen = new Map<string, string>();
    const bad: string[] = [];
    const missing: string[] = [];
    const walk = (dir: string, root: boolean) => {
      const pkg = JSON.parse(readFileSync(join(dir, 'package.json'), 'utf8')) as Pkg;
      const key = `${pkg.name}@${pkg.version}`;
      if (seen.has(key)) return;
      seen.set(key, licenseOf(pkg));
      // Workspace packages (`@ifa/*`) are ours; their own dependencies are checked.
      if (!root && !pkg.name.startsWith('@ifa/') && !permissive(licenseOf(pkg))) bad.push(`${key}: ${licenseOf(pkg) || 'none'}`);
      for (const name of Object.keys(pkg.dependencies ?? {})) {
        const d = resolve(dir, name);
        if (d) walk(d, false);
        else missing.push(`${key} → ${name}`);
      }
      // Optional ones too, when installed here (a platform-specific build may be absent).
      for (const name of Object.keys(pkg.optionalDependencies ?? {})) {
        const d = resolve(dir, name);
        if (d) walk(d, false);
      }
    };
    walk(APP, true);
    expect(missing).toEqual([]);
    expect(bad).toEqual([]);
    expect(seen.size).toBeGreaterThan(10);
    expect([...seen.keys()].some((k) => k.startsWith('postprocessing@'))).toBe(true);
  });
});
