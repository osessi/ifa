import { realpathSync } from 'node:fs';
import { homedir } from 'node:os';
import { basename, dirname, isAbsolute, join, resolve, sep } from 'node:path';
import { z } from 'zod';
import type { Db } from '../db/open.js';
import { getSetting } from '../settings/store.js';
import type { Risk, ToolSpec } from '../tools/types.js';

/** Politique de Legba, lue dans les réglages `legba.*`. Chemins interdits déjà développés. */
export interface LegbaPolicy {
  overrides: Record<string, 'allow' | 'confirm'>;
  deniedTools: string[];
  deniedApps: string[];
  deniedPaths: string[];
  /** Dossier personnel pour développer `~` dans les cibles ; défaut `os.homedir()`. */
  home?: string;
}

export const DEFAULT_DENIED_PATHS: readonly string[] = ['~/.ssh', '~/.gnupg', '~/Library/Keychains'];

export type Decision =
  | { kind: 'allow' }
  | { kind: 'confirm' }
  | { kind: 'biometric' }
  | { kind: 'deny'; reason: 'denied_tool' | 'denied_target' };

const RISK_ORDER: Risk[] = ['read', 'local_write', 'external', 'irreversible'];

/**
 * Tools only the owner may use, in person: refused (before Legba) on a tainted turn and on any turn the owner did not
 * start by asking in words (an automation, an event, a tap, a hotkey), and always confirmed by a click whatever the
 * overrides. Injected text never plants an automation; an automation never creates another one.
 */
export const OWNER_ONLY_TOOLS: ReadonlySet<string> = new Set(['automation_create']);

/**
 * Risque effectif : ouvrir un fichier avec une application peut lancer du code (application par
 * défaut, macros), c'est donc au moins une action externe, quel que soit le risque déclaré.
 */
export function effectiveRisk(spec: Pick<ToolSpec, 'risk' | 'opensFiles'>): Risk {
  const floor: Risk = spec.opensFiles ? 'external' : 'read';
  return RISK_ORDER.indexOf(floor) > RISK_ORDER.indexOf(spec.risk) ? floor : spec.risk;
}

function expandHome(p: string, home: string): string {
  if (p === '~') return home;
  if (p.startsWith('~/')) return home + p.slice(1);
  return p;
}

const fold = (p: string) => p.normalize('NFC').toLowerCase();

/**
 * Chemin réel (liens symboliques suivis). Cible inexistante : chemin réel de son plus proche
 * ancêtre existant, suivi du reste. `null` si la résolution échoue autrement (accès, boucle…).
 */
export function realPath(abs: string): string | null {
  const rest: string[] = [];
  let current = abs;
  for (;;) {
    try {
      return join(realpathSync.native(current), ...rest.reverse());
    } catch (e) {
      const code = (e as NodeJS.ErrnoException).code;
      if (code !== 'ENOENT' && code !== 'ENOTDIR') return null;
      const parent = dirname(current);
      if (parent === current) return null;
      rest.push(basename(current));
      current = parent;
    }
  }
}

/**
 * Formes comparables d'un chemin : lexicale (`..` résolus) et réelle (liens suivis), en NFC et
 * minuscules (APFS ignore la casse par défaut). `null` : chemin relatif ou non résoluble.
 */
function forms(p: string, home: string): string[] | null {
  const expanded = expandHome(p, home);
  if (!isAbsolute(expanded)) return null;
  const lexical = resolve(expanded);
  const real = realPath(lexical);
  if (real === null) return null;
  return [...new Set([fold(lexical), fold(real)])];
}

const under = (target: string, dir: string) => target === dir || target.startsWith(dir.endsWith(sep) ? dir : dir + sep);

/**
 * Vrai si `path` est un chemin interdit ou se trouve dessous, y compris à travers un lien
 * symbolique ; un chemin relatif ou non résoluble est refusé. Le cœur revérifie à l'usage.
 */
export function isDeniedPath(path: string, policy: LegbaPolicy): boolean {
  const home = policy.home ?? homedir();
  const targets = forms(path, home);
  if (targets === null) return true;
  return policy.deniedPaths.some((denied) => {
    const expanded = expandHome(denied, home);
    if (!isAbsolute(expanded)) return false;
    const lexical = resolve(expanded);
    const dirs = new Set([fold(lexical)]);
    const real = realPath(lexical);
    if (real !== null) dirs.add(fold(real));
    return targets.some((t) => [...dirs].some((d) => under(t, d)));
  });
}

/** Retire les éléments situés sous un chemin interdit (résultats de recherche). */
export function filterDenied<T extends { path: string }>(items: T[], policy: LegbaPolicy): T[] {
  return items.filter((item) => !isDeniedPath(item.path, policy));
}

const sameId = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase();

/**
 * `ctx.apps` : identifiants de bundle des applications visées, résolus par le cœur
 * (`apps.resolve`) ; absents alors que l'outil vise des applications → refus.
 */
export function decide<I>(
  spec: ToolSpec<I, unknown>,
  input: I,
  ctx: { tainted: boolean; apps?: string[] },
  policy: LegbaPolicy,
): Decision {
  if (policy.deniedTools.includes(spec.name)) return { kind: 'deny', reason: 'denied_tool' };
  const targets = spec.targets?.(input) ?? {};
  if ((targets.paths ?? []).some((p) => isDeniedPath(p, policy))) return { kind: 'deny', reason: 'denied_target' };
  if ((targets.apps ?? []).length > 0) {
    const ids = ctx.apps;
    if (!ids || ids.length !== targets.apps?.length) return { kind: 'deny', reason: 'denied_target' };
    if (ids.some((id) => policy.deniedApps.some((d) => sameId(id, d)))) return { kind: 'deny', reason: 'denied_target' };
  }

  const override = Object.hasOwn(policy.overrides, spec.name) ? policy.overrides[spec.name] : undefined;
  const risk = effectiveRisk(spec);
  if (risk === 'irreversible') return { kind: 'biometric' };
  if (OWNER_ONLY_TOOLS.has(spec.name)) return { kind: 'confirm' };
  // Une action protégée du cœur demande toujours : sans clic, le cœur n'émet pas de jeton.
  if (spec.approval?.(input)) return { kind: 'confirm' };
  switch (risk) {
    case 'read':
      if (override === 'confirm') return { kind: 'confirm' };
      // Tour contaminé : une lecture à effet, ou qui passe par Internet (les arguments pourraient
      // emporter ce que le contenu non fiable a dicté), demande confirmation.
      return (spec.sideEffects || spec.egress) && ctx.tainted ? { kind: 'confirm' } : { kind: 'allow' };
    case 'local_write':
    case 'external':
      // Un tour contaminé par du contenu non fiable ignore l'assouplissement.
      return override === 'allow' && !ctx.tainted ? { kind: 'allow' } : { kind: 'confirm' };
  }
}

const overridesSchema = z.record(z.string(), z.unknown());
const listSchema = z.array(z.string().min(1));

/** Réglage absent ou mal formé → valeur par défaut. */
export function loadPolicy(db: Db, home: string = homedir()): LegbaPolicy {
  return policyFromSettings((key) => getSetting(db, key), home);
}

/** Comme `loadPolicy`, à partir d'un lecteur de réglages (`null` : réglage absent). */
export function policyFromSettings(get: (key: string) => unknown, home: string = homedir()): LegbaPolicy {
  const rawOverrides = overridesSchema.safeParse(get('legba.overrides'));
  const overrides: LegbaPolicy['overrides'] = {};
  if (rawOverrides.success) {
    for (const [name, value] of Object.entries(rawOverrides.data)) {
      if (value === 'allow' || value === 'confirm') overrides[name] = value;
    }
  }
  const list = (key: string, fallback: readonly string[]) => {
    const parsed = listSchema.safeParse(get(key));
    return parsed.success ? parsed.data : [...fallback];
  };
  return {
    overrides,
    deniedTools: list('legba.denied_tools', []),
    deniedApps: list('legba.denied_apps', []),
    deniedPaths: list('legba.denied_paths', DEFAULT_DENIED_PATHS).map((p) => expandHome(p, home)),
    home,
  };
}
