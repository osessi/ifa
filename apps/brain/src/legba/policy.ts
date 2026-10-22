import { realpathSync } from 'node:fs';
import { homedir } from 'node:os';
import path from 'node:path';
import { z } from 'zod';
import type { Db } from '../db/open.js';
import { appIdKey, currentOs, deniedPathsFor, pathKey, type Os } from '../platform.js';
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
  /** Path rules (separators, case) of this OS; default `currentOs()`. */
  os?: Os;
}

/** The macOS list (`deniedPathsFor('macos')`); other OSes get theirs from `deniedPathsFor`. */
export const DEFAULT_DENIED_PATHS: readonly string[] = deniedPathsFor('macos');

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


/** Path functions and comparison key of `os` (Windows paths are win32 whatever the host, for tests). */
const rulesOf = (os: Os) => ({
  os,
  p: os === 'windows' ? path.win32 : path.posix,
  fold: (s: string) => pathKey(os, s.normalize('NFC')),
  // Windows paths are only looked up on disk on Windows; elsewhere (tests) their lexical form stands for the real one.
  disk: os !== 'windows' || process.platform === 'win32',
});
type Rules = ReturnType<typeof rulesOf>;

/**
 * A Windows UNC or device path (`\\server\share`, `//server/share`, `\\?\UNC\…`, `\\.\…`, `\\?\GLOBALROOT\…`, `\??\…`): only
 * `\\?\C:\…` (a local drive) is not. Such a path is never looked up: opening a remote root sends the owner's
 * credentials (NTLM) to that host, and `\\localhost\C$` or a volume device would launder a local denied path.
 */
const remoteOrDevice = (p: string) => {
  const s = p.replace(/\//g, '\\');
  if (/^\\\\\?\\[a-z]:(\\|$)/i.test(s)) return false;
  return s.startsWith('\\\\') || s.startsWith('\\??\\');
};

/**
 * A Windows path naming a stream (`x::$DATA`, `.ssh::$INDEX_ALLOCATION\…`, `a.txt:hidden`): `:` is illegal in Windows
 * names except for streams, so any `:` after the drive designator is refused, as is a drive-relative `C:x`.
 */
const streamOrDriveRelative = (p: string) => {
  const s = p.replace(/\//g, '\\').replace(/^\\\\\?\\/, '');
  if (/^[a-z]:(?!\\)/i.test(s)) return true;
  return s.replace(/^[a-z]:/i, '').includes(':');
};

/** Windows targets refused on their spelling alone, before any disk access. */
const refusedSpelling = (p: string) => remoteOrDevice(p) || streamOrDriveRelative(p);

/**
 * Chemin réel (liens symboliques suivis). Cible inexistante : chemin réel de son plus proche
 * ancêtre existant, suivi du reste. `null` si la résolution échoue autrement (accès, boucle,
 * racine introuvable…).
 */
function realPath(abs: string, { p, disk }: Rules): string | null {
  if (!disk) return abs;
  const rest: string[] = [];
  let current = abs;
  for (;;) {
    try {
      return p.join(realpathSync.native(current), ...rest.reverse());
    } catch (e) {
      const code = (e as NodeJS.ErrnoException).code;
      if (code !== 'ENOENT' && code !== 'ENOTDIR') return null;
      const parent = p.dirname(current);
      if (parent === current) return null;
      rest.push(p.basename(current));
      current = parent;
    }
  }
}

/**
 * Formes comparables d'un chemin : lexicale (`..` résolus) et réelle (liens suivis), sous la clé
 * `pathKey` de l'OS (NFC ; minuscules sur macOS et Windows). `null` : chemin relatif ou non résoluble.
 */
function forms(target: string, home: string, rules: Rules): string[] | null {
  const expanded = expandHome(target, home);
  if (!rules.p.isAbsolute(expanded)) return null;
  if (rules.os === 'windows' && refusedSpelling(expanded)) return null;
  const lexical = rules.p.resolve(expanded);
  const real = realPath(lexical, rules);
  if (real === null) return null;
  // A link or mapped drive that leads to a share or a device: refused (every access after this lookup).
  if (rules.os === 'windows' && refusedSpelling(real)) return null;
  return [...new Set([rules.fold(lexical), rules.fold(real)])];
}

const under = (target: string, dir: string, sep: string) => target === dir || target.startsWith(dir.endsWith(sep) ? dir : dir + sep);

/**
 * Vrai si `path` est un chemin interdit ou se trouve dessous, y compris à travers un lien
 * symbolique ; un chemin relatif ou non résoluble est refusé, comme tout chemin UNC ou de
 * périphérique sous Windows (refusé avant tout accès au disque). Le cœur revérifie à l'usage.
 */
export function isDeniedPath(target: string, policy: LegbaPolicy): boolean {
  const home = policy.home ?? homedir();
  const rules = rulesOf(policy.os ?? currentOs());
  const targets = forms(target, home, rules);
  if (targets === null) return true;
  return policy.deniedPaths.some((denied) => {
    const expanded = expandHome(denied, home);
    if (!rules.p.isAbsolute(expanded)) return false;
    const lexical = rules.p.resolve(expanded);
    const dirs = new Set([rules.fold(lexical)]);
    // A UNC entry the owner listed is compared as written, never looked up.
    const real = rules.os === 'windows' && remoteOrDevice(expanded) ? null : realPath(lexical, rules);
    if (real !== null) dirs.add(rules.fold(real));
    return targets.some((t) => [...dirs].some((d) => under(t, d, rules.p.sep)));
  });
}

/** Retire les éléments situés sous un chemin interdit (résultats de recherche). */
export function filterDenied<T extends { path: string }>(items: T[], policy: LegbaPolicy): T[] {
  return items.filter((item) => !isDeniedPath(item.path, policy));
}

const sameId = (a: string, b: string) => {
  const os = currentOs();
  return appIdKey(os, a) === appIdKey(os, b);
};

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
export function loadPolicy(db: Db, home: string = homedir(), os: Os = currentOs()): LegbaPolicy {
  return policyFromSettings((key) => getSetting(db, key), home, os);
}

/** Comme `loadPolicy`, à partir d'un lecteur de réglages (`null` : réglage absent). */
export function policyFromSettings(get: (key: string) => unknown, home: string = homedir(), os: Os = currentOs()): LegbaPolicy {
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
    deniedPaths: list('legba.denied_paths', deniedPathsFor(os)).map((p) => expandHome(p, home)),
    home,
    os,
  };
}
