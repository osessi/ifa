import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { moduleDraftSchema, type ModuleDraft } from '@ifa/protocol';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import type { SecretStore } from '../secrets/store.js';
import { moduleManifestSchema, type GrantMark, type ModuleManifest } from './manifest.js';
import { moduleHttpAuth, moduleOAuthAuth, type ModuleStatus, type SupervisedModule, type SupervisorDeps } from './supervisor.js';

declare const __IFA_BUNDLED__: boolean | undefined;

/** Ifa's TypeScript-module host: next to the bundled brain; in development, the last `node build.mjs` output. */
export const moduleHostPath = (): string =>
  fileURLToPath(new URL(typeof __IFA_BUNDLED__ !== 'undefined' && __IFA_BUNDLED__ ? './module-host.mjs' : '../../dist/module-host.mjs', import.meta.url));

export type SourcePolicy = 'online' | 'local' | 'refuse';

/** An installed third-party module, as kept in the `modules` table. */
export interface InstalledModule {
  id: string;
  kind: ModuleDraft['kind'];
  name: string;
  version: string;
  /** What the owner filled in; secret names only, never their values. */
  config: ModuleDraft;
  manifest: ModuleManifest;
  sourcePolicy: SourcePolicy;
  enabled: boolean;
  /** Persisted state (`ModuleView['status']` adds the live `idle`/`running`). */
  status: ModuleStatus;
}

interface Row {
  id: string;
  kind: string;
  name: string;
  version: string;
  config_json: string;
  manifest_json: string;
  source_policy: string;
  enabled: number;
  status: string;
}

const STATUSES: readonly ModuleStatus[] = ['ok', 'needs_approval', 'needs_sign_in', 'failed'];
const POLICIES: readonly SourcePolicy[] = ['online', 'local', 'refuse'];

/** Rows are re-validated on read: a damaged one reads as absent rather than reaching the supervisor. */
function fromRow(r: Row): InstalledModule | null {
  const config = moduleDraftSchema.safeParse(JSON.parse(r.config_json));
  const manifest = moduleManifestSchema.safeParse(JSON.parse(r.manifest_json));
  if (!config.success || !manifest.success) return null;
  if (config.data.slug !== r.id || manifest.data.id !== r.id || config.data.kind !== r.kind) return null;
  return {
    id: r.id,
    kind: config.data.kind,
    name: r.name,
    version: r.version,
    config: config.data,
    manifest: manifest.data,
    sourcePolicy: POLICIES.includes(r.source_policy as SourcePolicy) ? (r.source_policy as SourcePolicy) : 'refuse',
    enabled: r.enabled === 1,
    status: STATUSES.includes(r.status as ModuleStatus) ? (r.status as ModuleStatus) : 'failed',
  };
}

const COLUMNS = 'id, kind, name, version, config_json, manifest_json, source_policy, enabled, status';

export function listModules(db: Db): InstalledModule[] {
  const rows = db.raw.prepare(`SELECT ${COLUMNS} FROM modules ORDER BY id`).all() as Row[];
  return rows.map(fromRow).filter((m): m is InstalledModule => m !== null);
}

export function getModule(db: Db, id: string): InstalledModule | null {
  const row = db.raw.prepare(`SELECT ${COLUMNS} FROM modules WHERE id = ?`).get(id) as Row | undefined;
  return row ? fromRow(row) : null;
}

/** Inserts or replaces (keeping `installed_at`); config and manifest are validated first. */
export function putModule(db: Db, m: InstalledModule, now: number = Date.now()): void {
  const config = moduleDraftSchema.parse(m.config);
  const manifest = moduleManifestSchema.parse(m.manifest);
  if (config.slug !== m.id || manifest.id !== m.id || config.kind !== m.kind) throw new Error('module id mismatch');
  db.raw
    .prepare(
      `INSERT INTO modules (${COLUMNS}, installed_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
       ON CONFLICT(id) DO UPDATE SET kind = excluded.kind, name = excluded.name, version = excluded.version,
         config_json = excluded.config_json, manifest_json = excluded.manifest_json, source_policy = excluded.source_policy,
         enabled = excluded.enabled, status = excluded.status, updated_at = excluded.updated_at`,
    )
    .run(m.id, m.kind, m.name, m.version, JSON.stringify(config), JSON.stringify(manifest), m.sourcePolicy, m.enabled ? 1 : 0, m.status, now, now);
}

export function deleteModule(db: Db, id: string): boolean {
  return db.raw.prepare('DELETE FROM modules WHERE id = ?').run(id).changes > 0;
}

const expandHome = (p: string, home: string) => (p === '~' ? home : p.startsWith('~/') ? path.join(home, p.slice(2)) : p);
const realOr = (p: string) => {
  try {
    return fs.realpathSync.native(p);
  } catch {
    return path.resolve(p);
  }
};

/**
 * The owner grants of `m` resolved and fingerprinted now (on an owner click only: this reads the folders). A start
 * then trusts these real paths and only compares the folder's identity.
 */
export function markGrants(m: InstalledModule, home: string = os.homedir()): InstalledModule {
  const p = m.kind === 'mcp_stdio' && m.config.kind === 'mcp_stdio' ? m.config.permissions : m.manifest.permissions;
  const grants: GrantMark[] = [...new Set([...p.read, ...p.write])].map((from) => {
    const real = realOr(expandHome(from, home));
    const st = fs.statSync(real, { bigint: true, throwIfNoEntry: false });
    return { from, path: real, dev: st ? String(st.dev) : null, ino: st ? String(st.ino) : null };
  });
  return { ...m, manifest: { ...m.manifest, grants } };
}

/** How the supervisor starts an installed module. */
export function supervisedOf(m: InstalledModule, home: string = os.homedir(), hostPath: string = moduleHostPath()): SupervisedModule {
  const base = { id: m.id, name: m.name, manifest: m.manifest, enabled: m.enabled, status: m.status };
  const c = m.config;
  // The real paths checked on the owner's click; never resolved here (a start reads nothing inside a grant).
  const marks = m.manifest.grants ?? [];
  const grant = (ps: string[]) => ps.map((p) => marks.find((g) => g.from === p)?.path ?? expandHome(p, home));
  if (c.kind === 'mcp_stdio') {
    return {
      ...base,
      kind: 'mcp_stdio',
      launch: {
        command: c.command,
        args: c.args,
        env: c.env,
        secrets: c.secretNames,
        network: c.permissions.network,
        readPaths: grant(c.permissions.read),
        writePaths: grant(c.permissions.write),
        grantMarks: marks,
      },
    };
  }
  if (c.kind === 'mcp_http') {
    return {
      ...base,
      kind: 'mcp_http',
      launch: { url: c.url, local: c.local, auth: c.auth.kind === 'header' ? 'key' : c.auth.kind === 'oauth' ? 'oauth' : null },
    };
  }
  // A TS module runs in Ifa's host under the same sandbox: its permissions are the approved manifest's. Its code is
  // `<module folder>/code` as stored (never resolved: the supervisor checks it is that real folder, read-only).
  const p = m.manifest.permissions;
  return {
    ...base,
    kind: 'ts',
    launch: {
      command: process.execPath,
      args: [hostPath, c.folder],
      env: {},
      secrets: [],
      network: p.network,
      readPaths: [realOr(hostPath), ...grant(p.read)],
      writePaths: grant(p.write),
      grantMarks: marks,
      code: true,
    },
  };
}

/**
 * The supervisor's `httpAuth`: the pasted key's header (`moduleHttpAuth`) or the OAuth access
 * token (`moduleOAuthAuth`), each sent only to the origin the core bound it to; nothing without auth.
 */
export function supervisorHttpAuth(get: (id: string) => Pick<InstalledModule, 'config'> | null, store: SecretStore): NonNullable<SupervisorDeps['httpAuth']> {
  return (s) => {
    const c = get(s.id)?.config;
    if (c?.kind !== 'mcp_http' || c.auth.kind === 'none') return async () => null;
    return c.auth.kind === 'oauth' ? moduleOAuthAuth(store, s.id, c.url) : moduleHttpAuth(store, s.id, c.auth, c.url);
  };
}

/** The supervisor's `modules` port on the table. */
export function supervisorModules(db: Db, home?: string, hostPath?: string): SupervisorDeps['modules'] {
  return {
    get: (id) => {
      const m = getModule(db, id);
      return m ? supervisedOf(m, home, hostPath) : null;
    },
    update: (id, patch) => {
      const sets: string[] = [];
      const args: (string | number)[] = [];
      if (patch.status !== undefined) {
        sets.push('status = ?');
        args.push(patch.status);
      }
      if (patch.enabled !== undefined) {
        sets.push('enabled = ?');
        args.push(patch.enabled ? 1 : 0);
      }
      if (sets.length === 0) return;
      db.raw.prepare(`UPDATE modules SET ${sets.join(', ')}, updated_at = ? WHERE id = ?`).run(...args, Date.now(), id);
      // The supervisor switches a module off only after a crash loop.
      if (patch.enabled === false) appendAudit(db, { actor: 'system', action: 'module.disabled', payload: { id, reason: 'crash_loop' } });
    },
  };
}
