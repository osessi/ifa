import { createHash } from 'node:crypto';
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
import type { SettingsReader } from '../tools/types.js';
import { BUILTIN_MODULES } from './builtin.js';
import { reviewTool } from './install.js';
import { canonical, exposedName, hostManifestSchema, type HostManifest, type ManifestTool, type ModuleManifest } from './manifest.js';
import { McpAuthError, type RemoteTool } from './mcp.js';
import { deleteModule, getModule, listModules, putModule, supervisedOf, type InstalledModule, type SourcePolicy } from './store.js';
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
  supervisor: Pick<ModuleSupervisor, 'probe' | 'reset' | 'log' | 'pins' | 'isLive'>;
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
    const tools: DiscoveredTool[] = probed.tools.map((t) => {
      const r = reviewTool(t, undefined, names);
      const risk = proposedRisk(t, probed.host);
      return {
        name: t.name,
        description: r.description,
        inputSchema: r.inputSchema ?? {},
        annotations: t.annotations,
        warnings: r.blocked && !r.warnings.includes('suspicious') ? [...r.warnings, 'blocked'] : r.warnings,
        risk,
        locked: risk === 'irreversible' && isDestructive(t, probed.host),
      };
    });
    const permissions = probed.host?.permissions ?? (draft.kind === 'mcp_stdio' ? draft.permissions : NO_PERMISSIONS);
    const warnings = [
      ...(permissions.network === 'any' ? ['network_any'] : []),
      ...(permissions.write.length > 0 ? ['write_outside_module'] : []),
      ...(tools.length > MANY_TOOLS ? ['many_tools'] : []),
    ];
    const manifest = probed.host ? { name: probed.host.name, version: probed.host.version, permissions: probed.host.permissions } : null;
    return { tools, manifest, warnings };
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
        const a = approved.get(t.name)!;
        const r = reviewTool(t, a.description, listed);
        if (a.exposed && (r.blocked || r.inputSchema === null)) fail('tool_blocked');
        const destructive = isDestructive(t, probed.host);
        if (destructive && a.risk !== 'irreversible') fail('risk_too_low');
        const name = exposedName(slug, t.name, taken);
        taken.add(name);
        return {
          name: t.name,
          exposedName: name,
          description: r.description || t.name.slice(0, 300),
          risk: a.risk,
          inputSchema: r.inputSchema ?? { type: 'object' },
          timeoutMs: probed.host?.tools.find((h) => h.name === t.name)?.timeoutMs ?? 30_000,
          hash: r.hash,
          ...(a.exposed ? {} : { exposed: false }),
          ...(destructive ? { destructive: true } : {}),
        };
      });
      const manifest: ModuleManifest = {
        id: slug,
        name: draft.name,
        version: probed.host?.version ?? '1',
        kind: draft.kind,
        permissions,
        tools,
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

  async update(p: { id: string; enabled?: boolean; toolRisks?: Record<string, Risk>; approvePins?: boolean }): Promise<void> {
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
    if (p.approvePins) {
      m = { ...m, manifest: { ...m.manifest, tools: await this.repin(m) }, status: 'ok' };
      putModule(this.deps.db, m);
      this.audit('module.updated', { id: m.id, change: 'pins' });
    }
    if (p.enabled !== undefined && p.enabled !== m.enabled) {
      // Switched back on after a crash loop: a fresh start.
      m = { ...m, enabled: p.enabled, status: p.enabled && m.status === 'failed' ? 'ok' : m.status };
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
    fs.rmSync(this.moduleDir(id), { recursive: true, force: true });
    deleteModule(this.deps.db, id);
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

  /** The server's tools now, pinned again: kept choices for known tools, proposed ones for new tools. */
  private async repin(m: InstalledModule): Promise<ManifestTool[]> {
    const listed = await this.probeInstalled(m);
    const names = listed.map((t) => t.name);
    const before = new Map(m.manifest.tools.map((t) => [t.name, t]));
    const taken = new Set<string>();
    return listed.map((t) => {
      const old = before.get(t.name);
      const r = reviewTool(t, undefined, names);
      const destructive = isDestructive(t, null) || old?.destructive === true;
      const exposed = old?.exposedName && !taken.has(old.exposedName) ? old.exposedName : exposedName(m.id, t.name, taken);
      taken.add(exposed);
      const risk = old ? (destructive ? 'irreversible' : old.risk) : proposedRisk(t, null);
      return {
        name: t.name,
        exposedName: exposed,
        description: old && old.hash === r.hash ? old.description : r.description || t.name.slice(0, 300),
        risk,
        inputSchema: r.inputSchema ?? { type: 'object' },
        timeoutMs: old?.timeoutMs ?? 30_000,
        hash: r.hash,
        // A tool the review blocks (suspicious text, refused schema) stays away from the model.
        ...(r.blocked || old?.exposed === false ? { exposed: false } : {}),
        ...(destructive ? { destructive: true } : {}),
      };
    });
  }

  private async probeInstalled(m: InstalledModule): Promise<RemoteTool[]> {
    try {
      return await this.deps.supervisor.probe(supervisedOf(m, this.deps.home, this.deps.hostPath));
    } catch (e) {
      return probeError(e, m.config);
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
    this.probing.set(draft.slug, m);
    try {
      return { tools: await this.deps.supervisor.probe(supervisedOf(m, this.deps.home, this.deps.hostPath)), host };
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
      // shortcut: the code sits in the module's own (writable) folder; the pins still catch a changed tool list.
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
    if (!getModule(this.deps.db, slug)) fs.rmSync(this.moduleDir(slug), { recursive: true, force: true });
  }

  private moduleDir(slug: string): string {
    return path.join(this.deps.modulesDir, slug);
  }

  private codeDir(slug: string): string {
    return path.join(this.moduleDir(slug), 'code');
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
  return fail('start_failed');
}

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
