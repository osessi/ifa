import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { moduleDraftSchema, type ModuleDraft } from '@ifa/protocol';
import type { Db } from '../db/open.js';
import { moduleManifestSchema, type ModuleManifest } from './manifest.js';
import type { ModuleStatus, SupervisedModule, SupervisorDeps } from './supervisor.js';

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

/** How the supervisor starts an installed module; `null` when it cannot be started yet. */
export function supervisedOf(m: InstalledModule, home: string = os.homedir()): SupervisedModule | null {
  const base = { id: m.id, name: m.name, manifest: m.manifest, enabled: m.enabled, status: m.status };
  const c = m.config;
  if (c.kind === 'mcp_stdio') {
    const grant = (ps: string[]) => ps.map((p) => realOr(expandHome(p, home)));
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
  return null; // shortcut: TS-function modules need Ifa's module host, Task 14 adds their launch.
}

/** The supervisor's `modules` port on the table. */
export function supervisorModules(db: Db, home?: string): SupervisorDeps['modules'] {
  return {
    get: (id) => {
      const m = getModule(db, id);
      return m ? supervisedOf(m, home) : null;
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
    },
  };
}
