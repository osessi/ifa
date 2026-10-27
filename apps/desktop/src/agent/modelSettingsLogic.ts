/**
 * Logique pure des réglages « Modèles » : rôles, préréglages, champs de clé, options par rôle,
 * canaux de réponse, coûts, raccourci. Aucun identifiant de modèle ni prix ici : ils viennent du
 * catalogue du cerveau (`models.catalog`), lu à l'exécution.
 */
import type { PresetId, Role } from '@ifa/protocol';

export type CloudRole = Exclude<Role, 'local_simple'>;
export const CLOUD_ROLES: readonly CloudRole[] = ['general', 'complex', 'vision'];
export const ROLE_ROWS: readonly Role[] = ['local_simple', 'general', 'complex', 'vision'];

/** Fournisseurs à clé (miroir de `PROVIDER_IDS` du cerveau et de `PROVIDERS` du coffre). */
export const KEYED_PROVIDERS = ['anthropic', 'openai', 'deepseek', 'google', 'mistral', 'openrouter', 'dashscope'] as const;
export type KeyedProvider = (typeof KEYED_PROVIDERS)[number];
/** Fournisseurs qu'on peut choisir pour un « autre modèle ». */
export const OTHER_MODEL_PROVIDERS = [...KEYED_PROVIDERS, 'ollama', 'openai-compatible'] as const;
const ROLE_PROVIDERS: readonly string[] = [...OTHER_MODEL_PROVIDERS, 'local'];

export interface RoleChoice {
  provider: string;
  model: string;
  baseUrl?: string;
}

export interface RolesConfig {
  general: RoleChoice | null;
  complex: RoleChoice | null;
  vision: RoleChoice | null;
}

export interface CatalogEntry {
  id: string;
  provider: string;
  label: string;
  roles: CloudRole[];
  vision: boolean;
  priceInPerM: number | null;
  priceOutPerM: number | null;
}

/** Réglage `models.custom` (forme validée par le cerveau). */
export interface CustomModel {
  provider: string;
  model: string;
  label?: string;
  baseUrl?: string;
  keySlug?: string;
  priceInPerM?: number | null;
  priceOutPerM?: number | null;
  tools: boolean;
  vision: boolean;
}

export interface Catalog {
  entries: CatalogEntry[];
  presets: Record<string, unknown>;
}

const isObject = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object' && !Array.isArray(v);
const isPrice = (v: unknown): v is number | null => v === null || (typeof v === 'number' && Number.isFinite(v) && v >= 0);

function parseEntry(v: unknown): CatalogEntry | null {
  if (!isObject(v)) return null;
  const { id, provider, label, roles, vision, priceInPerM, priceOutPerM } = v;
  if (typeof id !== 'string' || typeof provider !== 'string' || typeof label !== 'string') return null;
  if (!Array.isArray(roles) || typeof vision !== 'boolean' || !isPrice(priceInPerM) || !isPrice(priceOutPerM)) return null;
  const cloudRoles = roles.filter((r): r is CloudRole => CLOUD_ROLES.includes(r as CloudRole));
  return { id, provider, label, roles: cloudRoles, vision, priceInPerM, priceOutPerM };
}

/** Réponse de `models_catalog` ; les fiches invalides sont ignorées. */
export function parseCatalog(payload: unknown): Catalog {
  if (!isObject(payload)) return { entries: [], presets: {} };
  const entries = Array.isArray(payload.entries) ? payload.entries.map(parseEntry).filter((e): e is CatalogEntry => e !== null) : [];
  return { entries, presets: isObject(payload.presets) ? payload.presets : {} };
}

function parseChoice(v: unknown): RoleChoice | null {
  if (!isObject(v)) return null;
  const { provider, model, baseUrl } = v;
  if (typeof provider !== 'string' || !ROLE_PROVIDERS.includes(provider)) return null;
  if (typeof model !== 'string' || model.trim().length === 0) return null;
  if (baseUrl !== undefined && typeof baseUrl !== 'string') return null;
  return { provider, model, ...(typeof baseUrl === 'string' ? { baseUrl } : {}) };
}

/** Réglage `models.roles`, lu case par case (case invalide : `null`). */
export function readRoles(value: unknown): RolesConfig {
  const src = isObject(value) ? value : {};
  return { general: parseChoice(src.general), complex: parseChoice(src.complex), vision: parseChoice(src.vision) };
}

/** Réglage `models.custom` ; entrées invalides ignorées. */
export function readCustomModels(value: unknown): CustomModel[] {
  if (!Array.isArray(value)) return [];
  return value.filter((m): m is CustomModel => {
    if (!isObject(m) || typeof m.tools !== 'boolean' || typeof m.vision !== 'boolean') return false;
    return parseChoice(m) !== null && m.provider !== 'local';
  });
}

/** Rôles d'un préréglage, tels que rendus par le cerveau ; inconnu ou invalide : `null`. */
export function rolesForPreset(catalog: Catalog, id: PresetId): RolesConfig | null {
  const preset = catalog.presets[id];
  return isObject(preset) ? readRoles(preset) : null;
}

const sameModel = (a: RoleChoice, b: RoleChoice): boolean =>
  a.provider === b.provider && a.model === b.model && (a.provider !== 'openai-compatible' || a.baseUrl === b.baseUrl);

/** Ajoute ou remplace un modèle personnalisé (même fournisseur, modèle et point d'accès). */
export function withCustomModel(list: CustomModel[], model: CustomModel): CustomModel[] {
  const i = list.findIndex((m) => sameModel(m, model));
  if (i < 0) return [...list, model];
  return list.map((m, j) => (j === i ? model : m));
}

export type KeyField = { kind: 'builtin'; provider: KeyedProvider } | { kind: 'custom'; slug: string };

/**
 * Champs de clé à proposer : seulement les fournisseurs à clé des rôles choisis (Ollama, le
 * modèle local et un point d'accès sans clé n'en demandent pas), dans l'ordre des rôles.
 */
export function keyFields(roles: RolesConfig, custom: CustomModel[]): KeyField[] {
  const fields: KeyField[] = [];
  const add = (f: KeyField) => {
    const same = (g: KeyField) => (g.kind === 'builtin' && f.kind === 'builtin' ? g.provider === f.provider : g.kind === 'custom' && f.kind === 'custom' && g.slug === f.slug);
    if (!fields.some(same)) fields.push(f);
  };
  for (const role of CLOUD_ROLES) {
    const choice = roles[role];
    if (!choice) continue;
    if ((KEYED_PROVIDERS as readonly string[]).includes(choice.provider)) {
      add({ kind: 'builtin', provider: choice.provider as KeyedProvider });
    } else if (choice.provider === 'openai-compatible') {
      const slug = custom.find((m) => sameModel(m, choice))?.keySlug;
      if (slug) add({ kind: 'custom', slug });
    }
  }
  return fields;
}

/** Keyed providers other than OpenRouter, shown under « Autres fournisseurs ». */
export const OTHER_KEYED_PROVIDERS: readonly KeyedProvider[] = KEYED_PROVIDERS.filter((p) => p !== 'openrouter');

/**
 * The « Clés d'API » block: OpenRouter always first (one key, every model), then the other
 * providers, folded unless a role uses one of them. Independent of which roles are set.
 */
export function keyBlock(roles: RolesConfig): { others: readonly KeyedProvider[]; othersOpen: boolean } {
  const used = CLOUD_ROLES.some((r) => (OTHER_KEYED_PROVIDERS as readonly string[]).includes(roles[r]?.provider ?? ''));
  return { others: OTHER_KEYED_PROVIDERS, othersOpen: used };
}

/** The key a role's model needs but which is not saved; `null` if none is missing. */
export function missingKey(choice: RoleChoice | null, keys: Record<string, boolean>, customKeys: Record<string, boolean>, custom: CustomModel[]): KeyField | null {
  if (!choice) return null;
  if ((KEYED_PROVIDERS as readonly string[]).includes(choice.provider)) {
    return keys[choice.provider] === true ? null : { kind: 'builtin', provider: choice.provider as KeyedProvider };
  }
  if (choice.provider !== 'openai-compatible') return null;
  const slug = custom.find((m) => sameModel(m, choice))?.keySlug;
  return slug && customKeys[slug] !== true ? { kind: 'custom', slug } : null;
}

/** « Autre modèle » provider: OpenRouter when its key is saved (or none is), else the first saved key's. */
export function defaultOtherProvider(keys: Record<string, boolean>): KeyedProvider {
  if (keys.openrouter === true) return 'openrouter';
  return KEYED_PROVIDERS.find((p) => keys[p] === true) ?? 'openrouter';
}

/** An OpenRouter-style id (`vendor/model`) typed for a direct provider: it would fail there. */
export const looksLikeOpenRouterId = (provider: string, model: string): boolean =>
  model.includes('/') && (OTHER_KEYED_PROVIDERS as readonly string[]).includes(provider);

/** A model of OpenRouter's list (brain `models.openrouter_catalog`, tool-capable models only). */
export interface OpenRouterModel {
  id: string;
  label: string;
  vision: boolean;
  priceInPerM: number | null;
  priceOutPerM: number | null;
}

/** Answer of `models_openrouter_catalog`; invalid entries are skipped. */
export function parseOpenRouterModels(payload: unknown): OpenRouterModel[] {
  if (!isObject(payload) || !Array.isArray(payload.models)) return [];
  return payload.models.filter((m): m is OpenRouterModel => {
    if (!isObject(m)) return false;
    return typeof m.id === 'string' && m.id.trim() !== '' && typeof m.label === 'string' && typeof m.vision === 'boolean' && isPrice(m.priceInPerM) && isPrice(m.priceOutPerM);
  });
}

/** Picker rows for a role: image-reading models only for `vision`, filtered by the typed words. */
export function openRouterOptions(models: readonly OpenRouterModel[], role: CloudRole, query: string, limit = 60): OpenRouterModel[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const out: OpenRouterModel[] = [];
  for (const m of models) {
    if (role === 'vision' && !m.vision) continue;
    const hay = `${m.label} ${m.id}`.toLowerCase();
    if (!words.every((w) => hay.includes(w))) continue;
    out.push(m);
    if (out.length >= limit) break;
  }
  return out;
}

/** The `models.custom` entry a picked OpenRouter model becomes: provider, id, images and prices set. */
export const customFromOpenRouter = (m: OpenRouterModel): CustomModel => ({
  provider: 'openrouter',
  model: m.id,
  label: m.label.slice(0, 100),
  priceInPerM: m.priceInPerM,
  priceOutPerM: m.priceOutPerM,
  tools: true,
  vision: m.vision,
});

/**
 * « Passer par OpenRouter » for a model typed with a direct provider: OpenRouter's entry when
 * listed, else the old entry's image flag and prices kept; `null` while the list is still needed
 * (no old entry to copy: switching blind would turn images off).
 */
export function rerouteToOpenRouter(
  choice: RoleChoice,
  custom: CustomModel[],
  list: readonly OpenRouterModel[] | null,
): { entry: CustomModel } | { choice: RoleChoice } | null {
  const listed = list?.find((m) => m.id === choice.model);
  if (listed) return { entry: customFromOpenRouter(listed) };
  const old = custom.find((m) => sameModel(m, choice));
  if (old) {
    const { baseUrl: _b, keySlug: _k, ...rest } = old;
    return { entry: { ...rest, provider: 'openrouter' } };
  }
  return list && list.length > 0 ? { choice: { provider: 'openrouter', model: choice.model } } : null;
}

const price = new Intl.NumberFormat('fr-FR', { minimumFractionDigits: 2, maximumFractionDigits: 3 });

/** Prix par million de jetons (entrée / sortie), `null` s'il n'est pas connu. */
export function formatPricePerM(inPerM: number | null | undefined, outPerM: number | null | undefined): string | null {
  if (inPerM == null || outPerM == null) return null;
  return `${price.format(inPerM)} $ / ${price.format(outPerM)} $`;
}

export interface ModelOption {
  key: string;
  choice: RoleChoice;
  label: string;
  price: string | null;
  source: 'custom' | 'catalog' | 'local';
}

export const optionKey = (c: RoleChoice): string => `${c.provider}|${c.model}|${c.baseUrl ?? ''}`;

/**
 * Modèles proposés pour un rôle : personnalisés d'abord (outils pour `general` / `complex`,
 * images pour `vision`), puis le catalogue filtré par rôle, puis les modèles locaux installés
 * (texte seul, jamais pour `vision`).
 */
export function roleOptions(
  role: CloudRole,
  catalog: CatalogEntry[],
  custom: CustomModel[],
  localInstalled: { id: string; label: string }[],
): ModelOption[] {
  const fits = (m: { tools: boolean; vision: boolean }) => (role === 'vision' ? m.vision : m.tools);
  const own: ModelOption[] = custom.filter(fits).map((m) => {
    const choice: RoleChoice = { provider: m.provider, model: m.model, ...(m.baseUrl ? { baseUrl: m.baseUrl } : {}) };
    return { key: optionKey(choice), choice, label: m.label ?? m.model, price: formatPricePerM(m.priceInPerM, m.priceOutPerM), source: 'custom' };
  });
  const fromCatalog: ModelOption[] = catalog
    .filter((e) => e.roles.includes(role))
    .map((e) => ({ provider: e.provider, model: e.id, e }))
    .filter(({ provider, model }) => !own.some((o) => sameModel(o.choice, { provider, model })))
    .map(({ provider, model, e }) => ({
      key: optionKey({ provider, model }),
      choice: { provider, model },
      label: e.label,
      price: formatPricePerM(e.priceInPerM, e.priceOutPerM),
      source: 'catalog',
    }));
  const local: ModelOption[] =
    role === 'vision'
      ? []
      : localInstalled.map((m) => ({ key: optionKey({ provider: 'local', model: m.id }), choice: { provider: 'local', model: m.id }, label: m.label, price: null, source: 'local' }));
  return [...own, ...fromCatalog, ...local];
}

/** Repli d'un rôle vide : `general`, `local_simple`, ou pas de vision ; `null` s'il est choisi. */
export function fallbackNote(role: Role, roles: RolesConfig): 'general' | 'local_simple' | 'no_vision' | null {
  if (role === 'local_simple' || roles[role]) return null;
  if (role === 'vision') return 'no_vision';
  if (role === 'complex' && roles.general) return 'general';
  return 'local_simple';
}

export interface ReplyChannels {
  text: boolean;
  voice: boolean;
}

/** Checks or unchecks a reply channel; refused if no channel would remain active. */
export function setReplyChannel(ch: ReplyChannels, which: keyof ReplyChannels, checked: boolean): ReplyChannels {
  const next = { ...ch, [which]: checked };
  return next.text || next.voice ? next : ch;
}

export interface UsageRow {
  day: string;
  provider: string;
  model: string;
  inputTokens: number;
  outputTokens: number;
  costUsd: number | null;
}

/** Dépense connue du jour et de la période ; `unknown` si un coût n'est pas connu. */
export function costTotals(rows: UsageRow[], today: string): { today: number; month: number; unknown: boolean } {
  let todayTotal = 0;
  let month = 0;
  let unknown = false;
  for (const r of rows) {
    if (r.costUsd === null) {
      unknown = true;
      continue;
    }
    month += r.costUsd;
    if (r.day === today) todayTotal += r.costUsd;
  }
  return { today: todayTotal, month, unknown };
}

/** Jour local `AAAA-MM-JJ` (même convention que `usage.summary`). */
export function localDay(d: Date): string {
  const p = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}

export interface KeyPress {
  code: string;
  metaKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
}

/** Touche d'un raccourci global (lettres, chiffres, espace, F1–F12). */
function keyName(code: string): string | null {
  if (/^Key[A-Z]$/.test(code)) return code.slice(3);
  if (/^Digit[0-9]$/.test(code)) return code.slice(5);
  if (/^F([1-9]|1[0-2])$/.test(code)) return code;
  if (code === 'Space') return 'Space';
  return null;
}

/**
 * Raccourci au format du cœur (`CommandOrControl+Shift+Space`) ; `null` sans touche valide ou
 * sans modificateur autre que Maj (une simple lettre volerait la frappe dans toutes les apps).
 */
export function shortcutFromKey(e: KeyPress): string | null {
  const key = keyName(e.code);
  if (!key || !(e.metaKey || e.ctrlKey || e.altKey)) return null;
  const mods = [e.metaKey && 'CommandOrControl', e.ctrlKey && 'Control', e.altKey && 'Alt', e.shiftKey && 'Shift'].filter(Boolean);
  return [...mods, key].join('+');
}

const SYMBOLS: Record<string, string> = {
  CommandOrControl: '⌘',
  Command: '⌘',
  Control: '⌃',
  Alt: '⌥',
  Shift: '⇧',
  Space: 'Espace',
};

/** Raccourci affiché à la manière du Mac : `⌘ ⇧ Espace`. */
export function shortcutLabel(shortcut: string): string {
  return shortcut
    .split('+')
    .map((p) => SYMBOLS[p] ?? p)
    .join(' ');
}

const parseUrl = (url: string): URL | null => {
  try {
    return new URL(url);
  } catch {
    return null;
  }
};

/** Boucle locale littérale (`localhost`, `127.x.x.x`, `::1`) : même règle que le cerveau. */
function isLoopbackHost(host: string): boolean {
  const h = host.toLowerCase().replace(/^\[(.*)\]$/, '$1');
  return h === 'localhost' || h === '::1' || /^127(\.\d{1,3}){3}$/.test(h);
}

/**
 * Point d'accès compatible OpenAI (ou fournisseur personnalisé) : https, ou http sur la boucle
 * locale ; jamais d'identifiants dans l'URL (règle `isAllowedBaseUrl` du cerveau).
 */
export function isAllowedBaseUrl(url: string): boolean {
  const u = parseUrl(url.trim());
  if (!u || u.username || u.password) return false;
  return u.protocol === 'https:' || (u.protocol === 'http:' && isLoopbackHost(u.hostname));
}

/** URL d'Ollama : http ou https, sans identifiants (règle `isAllowedOllamaUrl` du cerveau). */
export function isAllowedOllamaUrl(url: string): boolean {
  const u = parseUrl(url.trim());
  return !!u && !u.username && !u.password && (u.protocol === 'http:' || u.protocol === 'https:');
}
