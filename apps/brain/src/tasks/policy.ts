import type { SensitiveApp } from '@ifa/protocol';
import { sourcePolicy } from '../legba/sources.js';
import type { SettingsReader } from '../tools/types.js';
import { BUNDLE_SOURCES, CATALOG, type CatalogApp } from './catalog.js';

/** Owner's per-source choice for screen content. */
export type ScreenPolicy = 'online' | 'local' | 'refuse';
export type PolicyOf = (source: string) => ScreenPolicy;

/** The owner's choice (`privacy.sources`, step 6's `sourcePolicy`), read at each call. */
export const settingsPolicyOf =
  (settings: SettingsReader): PolicyOf =>
  (source) =>
    sourcePolicy(settings, source);

const RANK: Record<ScreenPolicy, number> = { online: 0, local: 1, refuse: 2 };

/** The source whose policy is strictest (refuse > local > online); the first one on a tie. */
export function strictestSource(sources: readonly string[], policyOf: PolicyOf): string | undefined {
  let best: string | undefined;
  for (const s of sources) if (best === undefined || RANK[policyOf(s)] > RANK[policyOf(best)]) best = s;
  return best;
}

/** Sensitive apps for `screen.session.start`: catalog apps and bundle-only sources not `online`. */
export function sensitiveApps(policyOf: PolicyOf, catalog: readonly CatalogApp[] = CATALOG): SensitiveApp[] {
  const apps: SensitiveApp[] = [];
  const add = (app: Omit<SensitiveApp, 'access'>) => {
    const access = policyOf(app.source);
    if (access !== 'online') apps.push({ ...app, access });
  };
  for (const a of catalog) add({ source: a.source, bundles: [...a.bundles], hosts: [...a.hosts], names: [...a.names] });
  for (const [bundle, source] of Object.entries(BUNDLE_SOURCES)) add({ source, bundles: [bundle], hosts: [], names: [] });
  return apps;
}

/** Local-only sources of a screen session: `base` plus every known source whose policy is not `online`. */
export function screenLocalOnlySources(policyOf: PolicyOf, base: readonly string[]): string[] {
  const known = [...CATALOG.map((a) => a.source), ...Object.values(BUNDLE_SOURCES)];
  return [...new Set([...base, ...known.filter((s) => policyOf(s) !== 'online')])];
}
