import { createHash, randomBytes } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import {
  MODULE_ERROR_CODE,
  type DiscoveredTool,
  type Discovery,
  type InstallApproval,
  type ModuleDraft,
  type ModuleError,
  type ModulePermissions,
  type ModuleView,
  type Risk,
} from '@ifa/protocol';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { RpcError } from '../rpc/server.js';
import { ToolError } from '../tools/types.js';
import type { SettingsReader } from '../tools/types.js';
import { BUILTIN_MODULES } from './builtin.js';
import { TOOL_NAME_RE, checkPins, reviewTool } from './install.js';
import { MAX_MODULE_TOOLS, type GrantMark, canonical, exposedName, hostManifestSchema, type HostManifest, type ManifestTool, type ModuleManifest } from './manifest.js';
import { setSetting } from '../settings/store.js';
import { McpAuthError, type RemoteTool } from './mcp.js';
import { deleteModule, getModule, listModules, markGrants, putModule, supervisedOf, type InstalledModule, type SourcePolicy } from './store.js';
import type { ModuleSupervisor } from './supervisor.js';

/** More tools than this get a warning on the review screen. */
const MANY_TOOLS = 32;
const RISK_ORDER: Risk[] = ['read', 'local_write', 'external', 'irreversible'];
const NO_PERMISSIONS: ModulePermissions = { network: 'none', read: [], write: [] };

export class ModuleServiceError extends RpcError {
  constructor(readonly reason: ModuleError) {
    super(MODULE_ERROR_CODE, reason);
  }
}
const fail = (reason: ModuleError): never => {
  throw new ModuleServiceError(reason);
};

export interface ModuleServiceDeps {
  db: Db;
  supervisor: Pick<ModuleSupervisor, 'probe' | 'reset' | 'log' | 'pins' | 'isLive' | 'runtimeOf'>;
  settings: SettingsReader;
  /** Parent of every module folder (`<appData>/modules`). */
  modulesDir: string;
  reloadTools(): void;
  /** Ifa's TypeScript-module host (default `moduleHostPath()`). */
  hostPath?: string;
  home?: string;
}

/** What the probe found, before the owner's choices. */
interface Probed {
  tools: RemoteTool[];
  /** A TypeScript module's `module.json`. */
  host: HostManifest | null;
  /** The runtime folder a local server reads (shown on the review card). */
  runtime: string | null;
  /** The grants as checked on this owner's click. */
  grants: GrantMark[];
}

/**
 * Install, approval, update and removal of the owner's modules (« Bô »). Reachable only through
 * the `modules.*` methods, which the core accepts only from the settings window: the model has no
 * tool that installs, enables or configures a module.
 */
export class ModuleService {
  /** Digest of the tools each draft's last review showed the owner. */
  private readonly reviewed = new Map<string, string>();
  /** Drafts being started for review (their HTTP auth is looked up here). */
  private readonly probing = new Map<string, InstalledModule>();
  /** Digest of the tools each installed module's last pin review showed the owner. */
  private readonly pinReviews = new Map<string, string>();

  constructor(private readonly deps: ModuleServiceDeps) {}

  /** An installed module, or a draft being reviewed: the supervisor's HTTP auth reads its config. */
  configOf(id: string): Pick<InstalledModule, 'config'> | null {
    return this.probing.get(id) ?? getModule(this.deps.db, id);
  }

  list(): ModuleView[] {
    const disabled = this.deps.settings.get('modules.disabled');
    const off = new Set(Array.isArray(disabled) ? disabled : []);
    const builtins: ModuleView[] = BUILTIN_MODULES.map((b) => ({
      id: b.id,
      kind: 'builtin',
      name: b.id,
      enabled: !off.has(b.id),
      builtin: true,
      permissions: NO_PERMISSIONS,
      tools: [],
      status: off.has(b.id) ? 'disabled' : 'idle',
    }));
    return [...builtins, ...listModules(this.deps.db).map((m) => this.view(m))];
  }

  async discover(draft: ModuleDraft): Promise<Discovery> {
    this.checkSlug(draft.slug);
    let probed: Probed;
    try {
      probed = await this.probe(draft, null);
    } catch (e) {
      if (e instanceof ModuleServiceError && e.reason === 'needs_sign_in') {
        return { tools: [], manifest: null, warnings: ['needs_sign_in'] };
      }
      throw e;
    } finally {
      this.cleanUp(draft.slug);
    }
    this.reviewed.set(draft.slug, toolsDigest(probed.tools));
    const names = probed.tools.map((t) => t.name);
    const tools = probed.tools.map((t) => discovered(t, names, proposedRisk(t, probed.host), isDestructive(t, probed.host)));
    const permissions = probed.host?.permissions ?? (draft.kind === 'mcp_stdio' ? draft.permissions : NO_PERMISSIONS);
    const warnings = [
      ...(permissions.network === 'any' ? ['network_any'] : []),
      ...(permissions.write.length > 0 ? ['write_outside_module'] : []),
      ...(tools.length > MANY_TOOLS ? ['many_tools'] : []),
    ];
    const manifest = probed.host ? { name: probed.host.name, version: probed.host.version, permissions: probed.host.permissions } : null;
    return { tools, manifest, warnings, runtime: probed.runtime };
  }

  /**
   * What changed on an installed module's server since it was pinned, for the owner to review: the changed and new
   * tools as the install review shows them (a changed tool proposed at no less than its approved risk; a new one at
   * no less than a click), and the digest the approval must carry.
   */
  async reviewPins(id: string): Promise<{ tools: DiscoveredTool[]; digest: string }> {
    const m = getModule(this.deps.db, id) ?? fail('not_found');
    const listed = await this.probeInstalled(m);
    const pins = checkPins(m.manifest, listed);
    const digest = toolsDigest(listed);
    this.pinReviews.set(id, digest);
    const names = listed.map((t) => t.name);
    const before = new Map(m.manifest.tools.map((t) => [t.name, t]));
    const tools = listed
      .filter((t) => pins.changed.includes(t.name) || pins.added.includes(t.name))
      .map((t) => {
        const old = before.get(t.name);
        const destructive = isDestructive(t, null) || old?.destructive === true;
        const proposed = destructive ? 'irreversible' : maxRisk(proposedRisk(t, null), old ? old.risk : 'external');
        return discovered(t, names, proposed, destructive);
      });
    return { tools, digest };
  }

  async install(draft: ModuleDraft, approval: InstallApproval): Promise<{ id: string }> {
    const slug = draft.slug;
    this.checkSlug(slug);
    const permissions = draft.kind === 'mcp_http' ? NO_PERMISSIONS : approval.permissions;
    let probed: Probed;
    try {
      probed = await this.probe(draft, permissions);
    } catch (e) {
      this.cleanUp(slug);
      throw e;
    }
    try {
      // What the server lists now must be exactly what the owner reviewed.
      const seen = this.reviewed.get(slug);
      const approved = new Map(approval.tools.map((t) => [t.name, t]));
      const listed = probed.tools.map((t) => t.name);
      if (seen !== toolsDigest(probed.tools) || approved.size !== listed.length || !listed.every((n) => approved.has(n))) {
        fail('tools_changed');
      }
      const taken = new Set<string>();
      const tools: ManifestTool[] = probed.tools.map((t) => {
        const name = exposedName(slug, t.name, taken);
        taken.add(name);
        return approvedTool(t, approved.get(t.name)!, listed, name, isDestructive(t, probed.host), probed.host?.tools.find((h) => h.name === t.name)?.timeoutMs);
      });
      const manifest: ModuleManifest = {
        id: slug,
        name: draft.name,
        version: probed.host?.version ?? '1',
        kind: draft.kind,
        permissions,
        tools,
        grants: probed.grants,
      };
      const config: ModuleDraft =
        draft.kind === 'ts' ? { ...draft, folder: this.codeDir(slug) } : draft.kind === 'mcp_stdio' ? { ...draft, permissions } : draft;
      putModule(this.deps.db, {
        id: slug,
        kind: draft.kind,
        name: draft.name,
        version: manifest.version,
        config,
        manifest,
        sourcePolicy: approval.sourcePolicy,
        enabled: true,
        status: 'ok',
      });
    } catch (e) {
      this.cleanUp(slug);
      throw e;
    }
    this.reviewed.delete(slug);
    await this.deps.supervisor.reset(slug);
    this.deps.reloadTools();
    const net = permissions.network;
    this.audit('module.installed', {
      id: slug,
      kind: draft.kind,
      tools: approval.tools.filter((t) => t.exposed).length,
      network: draft.kind === 'mcp_http' ? 'hosts' : net === 'none' || net === 'any' ? net : 'hosts',
      read: permissions.read.length,
      write: permissions.write.length,
      sourcePolicy: approval.sourcePolicy,
    });
    return { id: slug };
  }

  async update(p: {
    id: string;
    enabled?: boolean;
    toolRisks?: Record<string, Risk>;
    approvePins?: boolean;
    approvedPins?: { digest: string; tools: InstallApproval['tools'] };
    reconnected?: boolean;
  }): Promise<void> {
    let m = getModule(this.deps.db, p.id) ?? fail('not_found');
    if (p.toolRisks) {
      const risks = p.toolRisks;
      if (!Object.keys(risks).every((n) => m.manifest.tools.some((t) => t.exposedName === n))) fail('not_found');
      const tools = m.manifest.tools.map((t) => {
        const risk = risks[t.exposedName];
        if (risk === undefined) return t;
        if (t.destructive && risk !== 'irreversible') fail('risk_too_low');
        return { ...t, risk };
      });
      m = { ...m, manifest: { ...m.manifest, tools } };
      putModule(this.deps.db, m);
      this.audit('module.updated', { id: m.id, change: 'risks' });
    }
    if (p.approvePins || p.approvedPins) {
      // Only what the owner saw on the pin review: no blind approval.
      const approvedPins = p.approvedPins ?? fail('tools_changed');
      // The owner's click: the grants are checked and fingerprinted again (a moved folder is approved here).
      const fresh = markGrants(m, this.deps.home);
      m = { ...fresh, manifest: { ...fresh.manifest, tools: await this.repin(fresh, approvedPins) }, status: 'ok' };
      putModule(this.deps.db, m);
      this.audit('module.updated', { id: m.id, change: 'pins' });
    }
    if (p.reconnected) {
      // A new sign-in: the server must accept it before the module comes back.
      await this.probeInstalled(m);
      if (m.status === 'needs_sign_in' || m.status === 'failed') {
        m = { ...m, status: 'ok' };
        putModule(this.deps.db, m);
        this.audit('module.updated', { id: m.id, change: 'reconnected' });
      }
    }
    if (p.enabled !== undefined && (p.enabled !== m.enabled || (p.enabled && m.status !== 'ok' && m.status !== 'needs_approval'))) {
      // Switched (back) on after a crash loop or a refused sign-in: a fresh start.
      const status = p.enabled && (m.status === 'failed' || m.status === 'needs_sign_in') ? 'ok' : m.status;
      m = { ...m, enabled: p.enabled, status };
      putModule(this.deps.db, m);
      this.audit('module.updated', { id: m.id, change: 'enabled' });
    }
    await this.deps.supervisor.reset(m.id);
    this.deps.reloadTools();
  }

  /** Process stopped, folder and row deleted; the core then deletes its secrets and tokens. */
  async remove(id: string): Promise<void> {
    if (!getModule(this.deps.db, id)) fail('not_found');
    await this.deps.supervisor.reset(id);
    this.removeDir(id);
    deleteModule(this.deps.db, id);
    this.forgetSettings(id);
    this.deps.reloadTools();
    this.audit('module.removed', { id });
  }

  log(id: string): string[] {
    if (!getModule(this.deps.db, id)) fail('not_found');
    return this.deps.supervisor.log(id);
  }

  private view(m: InstalledModule): ModuleView {
    const pins = this.deps.supervisor.pins(m.id);
    const tools: ModuleView['tools'] = m.manifest.tools
      .filter((t) => t.exposed !== false)
      .map((t) => ({
        exposedName: t.exposedName,
        name: t.name,
        risk: t.risk,
        pinned: pins?.changed.includes(t.name) ? 'changed' : 'ok',
        ...(t.destructive ? { locked: true } : {}),
      }));
    const taken = new Set(m.manifest.tools.map((t) => t.exposedName));
    for (const name of pins?.added ?? []) {
      const exposed = exposedName(m.id, name, taken);
      taken.add(exposed);
      tools.push({ exposedName: exposed, name, risk: 'external', pinned: 'new' });
    }
    const status: ModuleView['status'] = !m.enabled
      ? m.status === 'failed'
        ? 'failed'
        : 'disabled'
      : m.status === 'ok'
        ? this.deps.supervisor.isLive(m.id)
          ? 'running'
          : 'idle'
        : m.status;
    return {
      id: m.id,
      kind: m.kind,
      name: m.name,
      enabled: m.enabled,
      builtin: false,
      permissions: m.manifest.permissions,
      tools,
      status,
      draft: m.config,
      sourcePolicy: m.sourcePolicy as SourcePolicy,
    };
  }

  /**
   * The server's tools now, pinned again: unchanged ones as they were, changed and new ones exactly as the owner
   * approved them on the pin review, refused if the server changed since that review.
   */
  private async repin(m: InstalledModule, approval: { digest: string; tools: InstallApproval['tools'] }): Promise<ManifestTool[]> {
    const listed = await this.probeInstalled(m);
    const digest = toolsDigest(listed);
    if (this.pinReviews.get(m.id) !== approval.digest || digest !== approval.digest) fail('tools_changed');
    const pins = checkPins(m.manifest, listed);
    const toReview = [...pins.changed, ...pins.added];
    const approved = new Map(approval.tools.map((t) => [t.name, t]));
    if (approved.size !== toReview.length || !toReview.every((n) => approved.has(n))) fail('tools_changed');
    const names = listed.map((t) => t.name);
    const before = new Map(m.manifest.tools.map((t) => [t.name, t]));
    const taken = new Set<string>();
    const tools = listed.map((t) => {
      const old = before.get(t.name);
      if (old && !toReview.includes(t.name)) {
        taken.add(old.exposedName);
        return old;
      }
      return t;
    });
    const out = tools.map((t) => {
      if ('exposedName' in t) return t;
      const old = before.get(t.name);
      const exposed = old?.exposedName && !taken.has(old.exposedName) ? old.exposedName : exposedName(m.id, t.name, taken);
      taken.add(exposed);
      return approvedTool(t, approved.get(t.name)!, names, exposed, isDestructive(t, null) || old?.destructive === true, old?.timeoutMs);
    });
    this.pinReviews.delete(m.id);
    return out;
  }

  private async probeInstalled(m: InstalledModule): Promise<RemoteTool[]> {
    try {
      return checkListed(await this.deps.supervisor.probe(supervisedOf(markGrants(m, this.deps.home), this.deps.home, this.deps.hostPath)));
    } catch (e) {
      return probeError(e, m.config);
    }
  }

  /** A removed module leaves no Legba override, denied tool or source policy a later module of the same slug inherits. */
  private forgetSettings(id: string): void {
    const ours = (name: string) => name === `mod_${id}` || name.startsWith(`mod_${id}_`);
    const record = (key: string) => {
      const v = this.deps.settings.get(key);
      if (typeof v !== 'object' || v === null || Array.isArray(v) || !Object.keys(v).some(ours)) return;
      setSetting(this.deps.db, key, Object.fromEntries(Object.entries(v).filter(([k]) => !ours(k))));
    };
    record('legba.overrides');
    record('privacy.sources');
    const denied = this.deps.settings.get('legba.denied_tools');
    if (Array.isArray(denied) && denied.some((n) => typeof n === 'string' && ours(n))) {
      setSetting(this.deps.db, 'legba.denied_tools', denied.filter((n) => !(typeof n === 'string' && ours(n))));
    }
  }

  /**
   * Starts the draft in its sandbox (the approved permissions when given) and lists its tools. A
   * TypeScript module is first copied into its own folder, where it runs.
   */
  private async probe(draft: ModuleDraft, permissions: ModulePermissions | null): Promise<Probed> {
    let host: HostManifest | null = null;
    let config: ModuleDraft = draft;
    let manifestPermissions = permissions ?? NO_PERMISSIONS;
    if (draft.kind === 'ts') {
      host = this.copyTs(draft.folder, draft.slug);
      config = { ...draft, folder: this.codeDir(draft.slug) };
      // The module's own claims are only shown: the review runs it with no grant at all.
      manifestPermissions = permissions ?? NO_PERMISSIONS;
    } else if (draft.kind === 'mcp_stdio') {
      config = { ...draft, permissions: permissions ?? draft.permissions };
      manifestPermissions = config.permissions;
    }
    const m: InstalledModule = {
      id: draft.slug,
      kind: draft.kind,
      name: draft.name,
      version: '1',
      config,
      manifest: { id: draft.slug, name: draft.name, version: '1', kind: draft.kind, permissions: manifestPermissions, tools: [] },
      sourcePolicy: 'refuse',
      enabled: true,
      status: 'ok',
    };
    // The owner's click: grants resolved and fingerprinted now, kept with the install.
    const marked = markGrants(m, this.deps.home);
    this.probing.set(draft.slug, marked);
    try {
      const supervised = supervisedOf(marked, this.deps.home, this.deps.hostPath);
      const tools = checkListed(await this.deps.supervisor.probe(supervised));
      return { tools, host, runtime: supervised.kind === 'mcp_http' ? null : this.deps.supervisor.runtimeOf(supervised.launch), grants: marked.manifest.grants ?? [] };
    } catch (e) {
      return probeError(e, draft);
    } finally {
      this.probing.delete(draft.slug);
    }
  }

  private copyTs(folder: string, slug: string): HostManifest {
    let host: HostManifest;
    try {
      const src = fs.realpathSync.native(folder);
      const parsed = hostManifestSchema.safeParse(JSON.parse(fs.readFileSync(path.join(src, 'module.json'), 'utf8')));
      if (!parsed.success) return fail('invalid_manifest');
      host = parsed.data;
      const dest = this.codeDir(slug);
      fs.rmSync(dest, { recursive: true, force: true });
      // The code sits in the module's folder, write-denied to the module by its profile (`readOnly`).
      fs.cpSync(src, dest, { recursive: true, dereference: false, verbatimSymlinks: true });
    } catch (e) {
      if (e instanceof ModuleServiceError) throw e;
      return fail('invalid_manifest');
    }
    return host;
  }

  private checkSlug(slug: string): void {
    if (getModule(this.deps.db, slug) || BUILTIN_MODULES.some((b) => b.id === slug)) fail('slug_taken');
  }

  /** A draft that was not installed leaves no folder behind. */
  private cleanUp(slug: string): void {
    if (!getModule(this.deps.db, slug)) this.removeDir(slug);
  }

  /**
   * Moved aside inside the modules root first: the module's write rule no longer matches the moved tree, so a
   * child that outlived the stop cannot swap a folder for a link during the recursive delete.
   */
  private removeDir(slug: string): void {
    const aside = path.join(this.deps.modulesDir, `.removing-${slug}-${randomBytes(6).toString('hex')}`);
    try {
      fs.renameSync(this.moduleDir(slug), aside);
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code === 'ENOENT') return;
      throw e;
    }
    fs.rmSync(aside, { recursive: true, force: true });
  }

  private moduleDir(slug: string): string {
    return path.join(this.deps.modulesDir, slug);
  }

  /** Where the code is copied; a real path, as the supervisor checks it (`<real modules folder>/<slug>/code`). */
  private codeDir(slug: string): string {
    return path.join(fs.realpathSync.native(this.deps.modulesDir), slug, 'code');
  }

  /** Ids and counts only: never a command, an argument, an environment value or a URL. */
  private audit(action: string, payload: Record<string, unknown>): void {
    appendAudit(this.deps.db, { actor: 'user', action, payload });
  }
}

function probeError(e: unknown, draft: ModuleDraft): never {
  if (e instanceof ModuleServiceError) throw e;
  // A refused pasted key is the owner's to fix; any other 401 (OAuth, or none configured) asks for a sign-in.
  if (e instanceof McpAuthError) return fail(draft.kind === 'mcp_http' && draft.auth.kind === 'header' ? 'auth_failed' : 'needs_sign_in');
  // The sandbox refuses a grant that contains or overlaps a protected folder.
  if (e instanceof Error && e.message.startsWith('sandbox:')) return fail('grant_refused');
  if (e instanceof ToolError && e.code === 'runtime_refused') return fail('runtime_refused');
  if (e instanceof ToolError && e.code === 'write_refused') return fail('write_refused');
  return fail('start_failed');
}

/** At most 64 tools, each with a plain name (no invisible or bidirectional character reaches a card). */
function checkListed(tools: RemoteTool[]): RemoteTool[] {
  if (tools.length > MAX_MODULE_TOOLS || !tools.every((t) => TOOL_NAME_RE.test(t.name))) fail('invalid_tools');
  // A duplicate name could be pinned twice and never match its pins.
  if (new Set(tools.map((t) => t.name)).size !== tools.length) fail('invalid_tools');
  return tools;
}

/** One listed tool as a review shows it. */
function discovered(t: RemoteTool, names: string[], risk: Risk, destructive: boolean): DiscoveredTool {
  const r = reviewTool(t, undefined, names);
  return {
    name: t.name,
    description: r.description,
    inputSchema: r.inputSchema ?? {},
    annotations: t.annotations,
    warnings: r.blocked && !r.warnings.includes('suspicious') ? [...r.warnings, 'blocked'] : r.warnings,
    risk: destructive ? 'irreversible' : risk,
    locked: destructive,
  };
}

/** A tool pinned as the owner approved it (refused when kept but blocked, or a destructive one set below Touch ID). */
function approvedTool(
  t: RemoteTool,
  a: InstallApproval['tools'][number],
  names: string[],
  exposed: string,
  destructive: boolean,
  timeoutMs: number | undefined,
): ManifestTool {
  const r = reviewTool(t, a.description, names);
  if (a.exposed && (r.blocked || r.inputSchema === null)) fail('tool_blocked');
  if (destructive && a.risk !== 'irreversible') fail('risk_too_low');
  return {
    name: t.name,
    exposedName: exposed,
    description: r.description || t.name.slice(0, 300),
    risk: a.risk,
    inputSchema: r.inputSchema ?? { type: 'object' },
    timeoutMs: timeoutMs ?? 30_000,
    hash: r.hash,
    ...(a.exposed ? {} : { exposed: false }),
    ...(destructive ? { destructive: true } : {}),
  };
}

const maxRisk = (a: Risk, b: Risk): Risk => (RISK_ORDER.indexOf(a) >= RISK_ORDER.indexOf(b) ? a : b);

/** Digest of what the server declared (names, descriptions, schemas, annotations). */
const toolsDigest = (tools: RemoteTool[]) => createHash('sha256').update(canonical(tools)).digest('hex');

function isDestructive(t: RemoteTool, host: HostManifest | null): boolean {
  const claimed = host?.tools.find((h) => h.name === t.name)?.risk;
  return t.annotations.destructive === true || claimed === 'irreversible';
}

/** Owner decision 5: readOnly → read, destructive → irreversible, else external; a TS module's claim, never below read. */
function proposedRisk(t: RemoteTool, host: HostManifest | null): Risk {
  if (host) {
    const claimed = host.tools.find((h) => h.name === t.name)?.risk ?? 'external';
    return RISK_ORDER.indexOf(claimed) < 0 ? 'external' : claimed;
  }
  if (t.annotations.destructive) return 'irreversible';
  if (t.annotations.readOnly) return 'read';
  return 'external';
}
