import { describe, expect, it } from 'vitest';
import { z } from 'zod';
import { join } from 'node:path';
import { openDatabase } from '../src/db/open.js';
import { deleteModule, getModule, listModules, putModule, supervisorModules, type InstalledModule } from '../src/modules/store.js';
import { RemoteError } from '../src/rpc/server.js';
import { BUILTIN_MODULES, disabledBuiltinTools } from '../src/modules/builtin.js';
import { createRegistry, type AnyToolSpec, type SettingsReader } from '../src/tools/registry.js';
import type { CoreClient, ToolDeps, ToolMemory } from '../src/tools/types.js';
import type { ScreenToolDeps } from '../src/screen/tools.js';
import { DEEPSEEK, brainHarness, finished, label, ofTurn, until } from './fakes/brainRpc.js';
import { FakeModel, callTools, say } from './fakes/fakeModel.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const { brain, ready } = brainHarness(tmp);

const settingsOf = (values: Record<string, unknown> = {}): SettingsReader => ({
  get: (key) => (Object.hasOwn(values, key) ? values[key] : null),
});
const core: CoreClient = {
  request: (async () => {
    throw new RemoteError(-32601, 'method not found');
  }) as CoreClient['request'],
};

function deps(settings: Record<string, unknown> = {}): ToolDeps {
  return {
    core,
    fetch: (async () => {
      throw new Error('no network in tests');
    }) as typeof fetch,
    settings: settingsOf(settings),
    now: () => new Date('2026-10-21T09:00:00Z'),
    home: tmp(),
    // Tools are only built here, never run.
    memory: {} as ToolMemory,
  };
}
const screen = {} as ScreenToolDeps;

const moduleTool = (name: string, over: Partial<AnyToolSpec> = {}): AnyToolSpec => ({
  name,
  description: `Module tool ${name}.`,
  risk: 'read',
  sideEffects: false,
  output: 'untrusted',
  source: 'mod_mail',
  module: 'mail',
  input: z.object({}),
  summarize: () => name,
  run: async () => ({}),
  ...over,
});

describe('built-in modules and the rebuildable registry', () => {
  it('every_builtin_tool_has_one_module', () => {
    const names = createRegistry(deps(), screen).names();
    const owners = new Map<string, string[]>();
    for (const m of BUILTIN_MODULES) for (const t of m.tools) owners.set(t, [...(owners.get(t) ?? []), m.id]);
    for (const n of names) expect(owners.get(n), n).toHaveLength(1);
    // No module lists a tool that does not exist.
    expect([...owners.keys()].sort()).toEqual(names);
    expect(new Set(BUILTIN_MODULES.map((m) => m.id)).size).toBe(BUILTIN_MODULES.length);
    const reg = createRegistry(deps(), screen);
    for (const m of BUILTIN_MODULES) for (const t of m.tools) expect(reg.get(t)?.module, t).toBe(m.id);
  });

  it('disabled_module_tools_absent', () => {
    const settings = { 'modules.disabled': ['weather', 'files', 'nope', 42] };
    const disabled = disabledBuiltinTools(settingsOf(settings));
    expect([...disabled].sort()).toEqual(['file_file_away', 'file_get', 'files_move', 'files_open', 'files_reveal', 'files_search', 'files_trash', 'weather_get']);
    const reg = createRegistry(deps(settings), screen, { disabledTools: disabled });
    expect(reg.names().some((n) => n.startsWith('file') || n === 'weather_get')).toBe(false);
    expect(reg.get('weather_get')).toBeUndefined();
    expect(reg.toJsonSchemas().map((s) => s.name)).toEqual(reg.names());
    expect(reg.names()).toContain('time_now');
    expect(disabledBuiltinTools(settingsOf({ 'modules.disabled': 'weather' })).size).toBe(0);
    expect(disabledBuiltinTools(settingsOf()).size).toBe(0);
  });

  it('extra_tools_sorted_and_validated', () => {
    const reg = createRegistry(deps(), undefined, { extraTools: [moduleTool('mod_mail_send'), moduleTool('mod_mail_list')] });
    const names = reg.names();
    expect(names).toEqual([...names].sort());
    expect(names).toContain('mod_mail_list');
    expect(reg.get('mod_mail_send')?.module).toBe('mail');
    expect(() => createRegistry(deps(), undefined, { extraTools: [moduleTool('Bad Name')] })).toThrow();
    expect(() => createRegistry(deps(), undefined, { extraTools: [moduleTool('time_now')] })).toThrow(/double/);
    expect(() => createRegistry(deps(), undefined, { extraTools: [moduleTool('mod_mail_a'), moduleTool('mod_mail_a')] })).toThrow(/double/);
    // A disabled name never comes back through the extra tools.
    expect(createRegistry(deps(), undefined, { extraTools: [moduleTool('mod_mail_a')], disabledTools: new Set(['mod_mail_a']) }).get('mod_mail_a')).toBeUndefined();
  });

  it('json_schema_overrides_zod_schema', () => {
    const jsonSchema = { type: 'object', properties: { to: { type: 'string', description: 'Recipient.' } }, required: ['to'] };
    const reg = createRegistry(deps(), undefined, {
      extraTools: [moduleTool('mod_mail_send', { input: z.object({ to: z.string() }).passthrough(), jsonSchema })],
    });
    const s = reg.toJsonSchemas().find((x) => x.name === 'mod_mail_send')!;
    expect(s.parameters).toEqual(jsonSchema);
    // A copy: the caller cannot change the registry's schema.
    (s.parameters as Record<string, unknown>).type = 'string';
    expect(reg.toJsonSchemas().find((x) => x.name === 'mod_mail_send')!.parameters.type).toBe('object');
    expect(() =>
      createRegistry(deps(), undefined, { extraTools: [moduleTool('mod_mail_bad', { jsonSchema: { type: 'string' } })] }),
    ).toThrow();
    // Without one, the zod schema is used.
    expect(reg.toJsonSchemas().find((x) => x.name === 'time_now')!.parameters.type).toBe('object');
  });

  it('reload_keeps_running_turn_snapshot', async () => {
    let b!: ReturnType<typeof brain>;
    const cloud = new FakeModel([
      // While the first turn runs, the owner switches the « system » module off.
      async () => {
        await b.call('settings.set', { key: 'modules.disabled', value: ['system'] });
        return callTools({ name: 'time_now', args: {} });
      },
      say('Il est 11 h.'),
      say('Plus d’heure.'),
    ]);
    b = brain({ cloud: { [DEEPSEEK]: cloud } });
    await ready(b);
    const first = (await b.call('agent.ask', { text: 'quelle heure est-il ?', trigger: 'text' })).result.turnId;
    await until(finished(b, first), 'first turn');
    expect(ofTurn(b, first).map(label)).toContain('tool time_now ok');
    expect(cloud.requests[1].tools.map((t) => t.name)).toContain('time_now');

    const second = (await b.call('agent.ask', { text: 'et maintenant ?', trigger: 'text' })).result.turnId;
    await until(finished(b, second), 'second turn');
    const tools = cloud.requests[2].tools.map((t) => t.name);
    expect(tools).not.toContain('time_now');
    expect(tools).toContain('weather_get');
  });
});

describe('installed modules table', () => {
  const installed = (over: Partial<InstalledModule> = {}): InstalledModule => ({
    id: 'notes',
    kind: 'mcp_stdio',
    name: 'Notes',
    version: '1.2.0',
    config: {
      kind: 'mcp_stdio',
      slug: 'notes',
      name: 'Notes',
      command: '/opt/notes/bin/notes-mcp',
      args: ['--stdio'],
      env: { NOTES_MODE: 'plain' },
      secretNames: ['NOTES_TOKEN'],
      permissions: { network: { hosts: ['api.notes.example'] }, read: ['~/Notes'], write: [] },
    },
    manifest: {
      id: 'notes',
      name: 'Notes',
      version: '1.2.0',
      kind: 'mcp_stdio',
      permissions: { network: { hosts: ['api.notes.example'] }, read: ['~/Notes'], write: [] },
      tools: [
        { name: 'list', exposedName: 'mod_notes_list', description: 'Lists notes.', risk: 'read', inputSchema: { type: 'object' }, timeoutMs: 30_000, hash: 'b'.repeat(64) },
      ],
    },
    sourcePolicy: 'local',
    enabled: true,
    status: 'ok',
    ...over,
  });

  it('installed_module_tools_reach_the_agent_on_reload', async () => {
    const cloud = new FakeModel([say('Rien.'), say('Toujours rien.')]);
    const modules = { connection: async () => ({}) as never, pins: () => undefined, moduleDir: (s: string) => `/modules/${s}` };
    const b = brain({ cloud: { [DEEPSEEK]: cloud }, modules });
    await ready(b);
    const first = (await b.call('agent.ask', { text: 'mes notes ?', trigger: 'text' })).result.turnId;
    await until(finished(b, first), 'first turn');
    expect(cloud.requests[0].tools.map((t) => t.name)).not.toContain('mod_notes_list');
    putModule(b.ctx.db!, installed());
    b.ctx.agent!.reloadTools();
    const second = (await b.call('agent.ask', { text: 'et maintenant ?', trigger: 'text' })).result.turnId;
    await until(finished(b, second), 'second turn');
    expect(cloud.requests[1].tools.map((t) => t.name)).toContain('mod_notes_list');
  });

  it('module_store_round_trip_and_supervisor_port', () => {
    const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
    try {
      expect(listModules(db)).toEqual([]);
      putModule(db, installed(), 1_000);
      expect(getModule(db, 'notes')).toEqual(installed());
      putModule(db, installed({ version: '1.3.0', enabled: false }), 2_000);
      expect(listModules(db).map((m) => [m.id, m.version, m.enabled])).toEqual([['notes', '1.3.0', false]]);
      expect(db.raw.prepare('SELECT installed_at, updated_at FROM modules').get()).toEqual({ installed_at: 1_000, updated_at: 2_000 });
      // Mismatched ids and invalid configs never reach the table.
      expect(() => putModule(db, installed({ id: 'other' }))).toThrow();
      expect(() => putModule(db, installed({ config: { ...installed().config, slug: 'Bad' } as InstalledModule['config'] }))).toThrow();

      const home = tmp();
      const port = supervisorModules(db, home);
      port.update('notes', { status: 'needs_approval', enabled: true });
      const sup = port.get('notes')!;
      expect(sup).toMatchObject({ id: 'notes', kind: 'mcp_stdio', enabled: true, status: 'needs_approval' });
      expect(sup.kind === 'mcp_stdio' && sup.launch).toMatchObject({
        command: '/opt/notes/bin/notes-mcp',
        secrets: ['NOTES_TOKEN'],
        network: { hosts: ['api.notes.example'] },
        readPaths: [join(home, 'Notes')],
        writePaths: [],
      });
      expect(port.get('absent')).toBeNull();

      // A damaged row reads as absent.
      db.raw.prepare("UPDATE modules SET manifest_json = '{}' WHERE id = 'notes'").run();
      expect(getModule(db, 'notes')).toBeNull();
      expect(listModules(db)).toEqual([]);
      expect(deleteModule(db, 'notes')).toBe(true);
      expect(deleteModule(db, 'notes')).toBe(false);
    } finally {
      db.close();
    }
  });
});
