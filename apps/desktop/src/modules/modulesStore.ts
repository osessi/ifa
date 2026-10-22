/**
 * Pure logic of the « Bô » settings: the add form and its draft, the review before install, the installed modules'
 * view. The draft bounds are the protocol's own schema (`moduleDraftSchema`); the brain checks everything again and
 * runs the review itself. Secret values never sit in a draft or a view: they go once to `module_secret_set`.
 */
import {
  moduleDraftSchema,
  type DiscoveredTool,
  type Discovery,
  type InstallApproval,
  type ModuleDraft,
  type ModulePermissions,
  type ModuleView,
  type Risk,
} from '@ifa/protocol';
import fr from '../i18n/fr.json';

export type Invoke = <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
export type DraftKind = ModuleDraft['kind'];
export type SourcePolicy = InstallApproval['sourcePolicy'];

export const RISKS: readonly Risk[] = ['read', 'local_write', 'external', 'irreversible'];
const SECRET_NAME_RE = /^[A-Z][A-Z0-9_]{0,63}$/;

/** What the add form holds; text areas stay text until `validateDraft`. */
export interface DraftForm {
  kind: DraftKind;
  slug: string;
  name: string;
  command: string;
  args: string;
  env: string;
  /** Secret names; their values are typed in password fields and sent on their own. */
  secretNames: string[];
  network: 'none' | 'hosts' | 'any';
  hosts: string;
  read: string;
  write: string;
  url: string;
  local: boolean;
  authKind: 'none' | 'header' | 'oauth';
  header: 'Authorization' | 'X-Api-Key';
  headerSecret: string;
  bearer: boolean;
  scopes: string;
  clientId: string;
  folder: string;
}

export const emptyForm = (kind: DraftKind): DraftForm => ({
  kind,
  slug: '',
  name: '',
  command: '',
  args: '',
  env: '',
  secretNames: [],
  network: 'none',
  hosts: '',
  read: '',
  write: '',
  url: '',
  local: false,
  authKind: 'none',
  header: 'Authorization',
  headerSecret: 'TOKEN',
  bearer: true,
  scopes: '',
  clientId: '',
  folder: '',
});

const lines = (t: string) =>
  t
    .split('\n')
    .map((l) => l.trim())
    .filter(Boolean);

export type DraftProblem = keyof typeof fr.modules.invalid;

/** The draft the brain receives, or the fields to fix (keys of `fr.modules.invalid`). */
export function validateDraft(f: DraftForm): { draft: ModuleDraft } | { problems: DraftProblem[] } {
  const problems = new Set<DraftProblem>();
  const permissions: ModulePermissions = {
    network: f.network === 'hosts' ? { hosts: lines(f.hosts) } : f.network,
    read: lines(f.read),
    write: lines(f.write),
  };
  const env: Record<string, string> = {};
  for (const l of lines(f.env)) {
    const i = l.indexOf('=');
    if (i <= 0) problems.add('env');
    else env[l.slice(0, i).trim()] = l.slice(i + 1).trim();
  }
  let draft: unknown;
  if (f.kind === 'mcp_stdio') {
    draft = { kind: f.kind, slug: f.slug.trim(), name: f.name.trim(), command: f.command.trim(), args: lines(f.args), env, secretNames: f.secretNames, permissions };
  } else if (f.kind === 'mcp_http') {
    const auth =
      f.authKind === 'header'
        ? { kind: 'header', header: f.header, name: f.headerSecret, scheme: f.bearer ? 'Bearer' : null }
        : f.authKind === 'oauth'
          ? { kind: 'oauth', scopes: f.scopes.split(/\s+/).filter(Boolean), clientId: f.clientId.trim() || null }
          : { kind: 'none' };
    draft = { kind: f.kind, slug: f.slug.trim(), name: f.name.trim(), url: f.url.trim(), local: f.local, auth };
  } else {
    draft = { kind: f.kind, slug: f.slug.trim(), name: f.name.trim(), folder: f.folder.trim() };
  }
  const r = moduleDraftSchema.safeParse(draft);
  if (!r.success) {
    for (const issue of r.error.issues) problems.add(problemOf(issue.path));
  }
  if (problems.size > 0 || !r.success) return { problems: [...problems] };
  return { draft: r.data };
}

function problemOf(path: readonly PropertyKey[]): DraftProblem {
  const [head, next] = path.map(String);
  const map: Record<string, DraftProblem> = {
    slug: 'slug',
    name: 'name',
    command: 'command',
    url: 'url',
    folder: 'folder',
    env: 'env',
    secretNames: 'secret',
    args: 'args',
    auth: next === 'scopes' ? 'scopes' : 'secret',
  };
  if (head === 'permissions') return next === 'network' ? 'hosts' : 'paths';
  return map[head ?? ''] ?? 'name';
}

/** A secret name the owner may add (the vault's rule), at most 8. */
export const validSecretName = (name: string, taken: readonly string[]): boolean =>
  SECRET_NAME_RE.test(name) && !taken.includes(name) && taken.length < 8;

/**
 * The form of an installed module (its details, a new sign-in): everything but secrets. A secret value is never
 * shown again, so its fields start empty.
 */
export function formOf(view: ModuleView): DraftForm & { secretValues: Record<string, string> } {
  const d = view.draft;
  const base = { ...emptyForm(d?.kind ?? 'mcp_stdio'), secretValues: {} as Record<string, string> };
  if (!d) return base;
  if (d.kind === 'mcp_stdio') {
    base.secretNames = d.secretNames;
    base.secretValues = Object.fromEntries(d.secretNames.map((n) => [n, '']));
  }
  if (d.kind === 'mcp_http' && d.auth.kind === 'header') base.secretValues = { [d.auth.name]: '' };
  return { ...base, slug: d.slug, name: d.name };
}

/** Names of the secrets a draft needs (env secrets of a local server, the pasted key of a remote one). */
export function secretNamesOf(d: ModuleDraft): string[] {
  if (d.kind === 'mcp_stdio') return d.secretNames;
  if (d.kind === 'mcp_http' && d.auth.kind === 'header') return [d.auth.name];
  return [];
}

/** The origin a remote module's secrets and tokens are bound to (`module_register`). */
export const originOf = (d: ModuleDraft): string | null => (d.kind === 'mcp_http' ? new URL(d.url).origin : null);

/** OAuth: the scopes shown before the browser opens (an empty list: the server's defaults). */
export const scopesToAsk = (d: ModuleDraft): string[] | null => (d.kind === 'mcp_http' && d.auth.kind === 'oauth' ? d.auth.scopes : null);

/** One tool on the review screen, as the owner edits it. */
export interface ReviewRow {
  name: string;
  /** The sanitised server text, editable. */
  description: string;
  original: string;
  risk: Risk;
  locked: boolean;
  keep: boolean;
  warnings: string[];
  /** The sanitised schema, as the model will see it. */
  schema: Record<string, unknown>;
}

export const reviewRows = (d: Discovery): ReviewRow[] =>
  d.tools.map((t: DiscoveredTool) => ({
    name: t.name,
    description: t.description,
    original: t.description,
    risk: t.risk,
    locked: t.locked,
    keep: !t.warnings.includes('blocked'),
    warnings: t.warnings,
    schema: t.inputSchema,
  }));

/** A kept tool whose suspicious text the owner has not rewritten, or a kept unusable one. */
export const rowBlocks = (r: ReviewRow): boolean =>
  r.keep && (r.warnings.includes('blocked') || (r.warnings.includes('suspicious') && r.description.trim() === r.original.trim()) || !r.description.trim());

/** « Installer » is enabled only when no suspicious warning remains and the server did not ask for a sign-in. */
export const canInstall = (d: Discovery, rows: readonly ReviewRow[]): boolean =>
  !d.warnings.includes('needs_sign_in') && !rows.some(rowBlocks);

/** Risks a tool may take: a destructive one stays at Touch ID. */
export const riskOptions = (locked: boolean | undefined): readonly Risk[] => (locked ? ['irreversible'] : RISKS);

export function approvalOf(rows: readonly ReviewRow[], permissions: ModulePermissions, sourcePolicy: SourcePolicy): InstallApproval {
  return {
    tools: rows.map((r) => ({
      name: r.name,
      exposed: r.keep,
      risk: r.locked ? 'irreversible' : r.risk,
      description: (r.description.trim() || r.name).slice(0, 300),
    })),
    permissions,
    sourcePolicy,
  };
}

const NONE: ModulePermissions = { network: 'none', read: [], write: [] };

/**
 * Permissions the review starts from: the owner's own draft for a local server. A TypeScript module's claims are
 * never pre-approved: they start empty and the owner ticks each one (`claimsOf`).
 */
export const permissionsOf = (d: ModuleDraft, _disc: Discovery): ModulePermissions => (d.kind === 'mcp_stdio' ? d.permissions : NONE);

/** One permission a TypeScript module asks for in its `module.json`, for the owner to tick. */
export type Claim = { kind: 'network'; value: ModulePermissions['network'] } | { kind: 'read' | 'write'; value: string };

export function claimsOf(disc: Discovery): Claim[] {
  const p = disc.manifest?.permissions;
  if (!p) return [];
  return [
    ...(p.network !== 'none' ? [{ kind: 'network' as const, value: p.network }] : []),
    ...p.read.map((value) => ({ kind: 'read' as const, value })),
    ...p.write.map((value) => ({ kind: 'write' as const, value })),
  ];
}

/** The permissions with one claim ticked or unticked. */
export function withClaim(p: ModulePermissions, c: Claim, on: boolean): ModulePermissions {
  if (c.kind === 'network') return { ...p, network: on ? c.value : 'none' };
  const list = on ? [...new Set([...p[c.kind], c.value])] : p[c.kind].filter((x) => x !== c.value);
  return { ...p, [c.kind]: list };
}

export const hasClaim = (p: ModulePermissions, c: Claim): boolean =>
  c.kind === 'network' ? JSON.stringify(p.network) === JSON.stringify(c.value) : p[c.kind].includes(c.value);

/** The slug is an installed module's or a built-in's: nothing is registered in the core for it. */
export const slugTaken = (items: readonly ModuleView[], slug: string): boolean => items.some((m) => m.id === slug);

/** Parameters of a tool's (sanitised) schema as the review shows them: `q: string, limit?: integer`. */
export function schemaParams(schema: Record<string, unknown>): string {
  const props = schema.properties;
  if (typeof props !== 'object' || props === null || Array.isArray(props)) return '';
  const required = new Set(Array.isArray(schema.required) ? schema.required : []);
  return Object.entries(props as Record<string, unknown>)
    .map(([name, sub]) => {
      const t = typeof sub === 'object' && sub !== null ? (sub as Record<string, unknown>).type : undefined;
      const type = Array.isArray(t) ? t.join('|') : typeof t === 'string' ? t : '?';
      return `${name}${required.has(name) ? '' : '?'}: ${type}`;
    })
    .join(', ');
}

/** French text of a `modules_*` failure (`erreur du cerveau -32050 : <reason>`). */
export function moduleError(e: unknown): string {
  const m = /:\s*([a-z_]+)\s*$/.exec(String(e instanceof Error ? e.message : e));
  const errors: Record<string, string> = fr.modules.error;
  return m && Object.hasOwn(errors, m[1]!) ? errors[m[1]!]! : errors.other!;
}

export const warningText = (w: string): string | null => {
  const t: Record<string, string> = fr.modules.warning;
  return Object.hasOwn(t, w) ? t[w]! : null;
};

export interface OAuthState {
  signedIn: boolean;
  scopes: string[];
  /** Host of the page opened in the browser, and the scopes it asks (the core's own list). */
  openedAt: string | null;
  asked: string[];
  failed: boolean;
}

export interface ModulesState {
  items: ModuleView[];
  logs: Record<string, string[]>;
  oauth: Record<string, OAuthState>;
}

export const initialModules: ModulesState = { items: [], logs: {}, oauth: {} };

export type ModulesEvent =
  | { kind: 'listed'; items: ModuleView[] }
  | { kind: 'log'; id: string; lines: string[] }
  | { kind: 'oauth_status'; slug: string; signedIn: boolean; scopes: string[] }
  | { kind: 'oauth_opened'; slug: string; host: string; scopes: string[] }
  | { kind: 'oauth_done'; slug: string; ok: boolean }
  | { kind: 'removed'; id: string };

const NO_OAUTH: OAuthState = { signedIn: false, scopes: [], openedAt: null, asked: [], failed: false };

export function reduceModules(s: ModulesState, ev: ModulesEvent): ModulesState {
  const oauth = (slug: string, patch: Partial<OAuthState>) => ({ ...s.oauth, [slug]: { ...(s.oauth[slug] ?? NO_OAUTH), ...patch } });
  switch (ev.kind) {
    case 'listed':
      return { ...s, items: ev.items };
    case 'log':
      return { ...s, logs: { ...s.logs, [ev.id]: ev.lines } };
    case 'oauth_status':
      return { ...s, oauth: oauth(ev.slug, { signedIn: ev.signedIn, scopes: ev.scopes }) };
    case 'oauth_opened':
      return { ...s, oauth: oauth(ev.slug, { openedAt: ev.host, asked: ev.scopes, failed: false }) };
    case 'oauth_done':
      return { ...s, oauth: oauth(ev.slug, { signedIn: ev.ok || (s.oauth[ev.slug]?.signedIn ?? false), failed: !ev.ok, openedAt: null }) };
    case 'removed': {
      const { [ev.id]: _log, ...logs } = s.logs;
      const { [ev.id]: _oauth, ...rest } = s.oauth;
      return { items: s.items.filter((m) => m.id !== ev.id), logs, oauth: rest };
    }
  }
}

export const builtinName = (id: string): string => {
  const names: Record<string, string> = fr.modules.builtin.names;
  return Object.hasOwn(names, id) ? names[id]! : id;
};

/** `modules.disabled` after switching a built-in module. */
export const withBuiltin = (disabled: readonly string[], id: string, on: boolean): string[] =>
  on ? disabled.filter((d) => d !== id) : [...new Set([...disabled, id])];
