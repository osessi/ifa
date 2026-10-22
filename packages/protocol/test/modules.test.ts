import { describe, expect, it } from 'vitest';
import {
  discoverySchema,
  installApprovalSchema,
  methods,
  moduleDraftSchema,
  moduleSlugSchema,
  moduleViewSchema,
} from '../src/index';

const none = { network: 'none', read: [], write: [] } as const;
const stdio = (over: Record<string, unknown> = {}) => ({
  kind: 'mcp_stdio',
  slug: 'notes',
  name: 'Notes',
  command: '/usr/local/bin/notes-mcp',
  args: [],
  env: {},
  secretNames: [],
  permissions: none,
  ...over,
});
const http = (url: string, local: boolean, auth: unknown = { kind: 'none' }) => ({
  kind: 'mcp_http',
  slug: 'remote',
  name: 'Remote',
  url,
  local,
  auth,
});

describe('modules', () => {
  it('module_slug_letters_only', () => {
    expect(moduleSlugSchema.safeParse('notes').success).toBe(true);
    for (const bad of ['mod1', 'A', 'a', 'x'.repeat(17), 'my_mod'])
      expect(moduleSlugSchema.safeParse(bad).success).toBe(false);
  });

  it('draft_http_requires_https_unless_local_loopback', () => {
    expect(moduleDraftSchema.safeParse(http('https://example.com/mcp', false)).success).toBe(true);
    expect(moduleDraftSchema.safeParse(http('http://example.com/mcp', false)).success).toBe(false);
    expect(moduleDraftSchema.safeParse(http('http://example.com/mcp', true)).success).toBe(false);
    expect(moduleDraftSchema.safeParse(http('http://127.0.0.1:8080', false)).success).toBe(false);
    expect(moduleDraftSchema.safeParse(http('http://127.0.0.1:8080', true)).success).toBe(true);
  });

  it('oauth_auth_bounds', () => {
    const oauth = (scopes: string[], clientId: string | null) =>
      http('https://example.com/mcp', false, {
        kind: 'oauth',
        scopes,
        clientId,
      });
    expect(moduleDraftSchema.safeParse(oauth(['read'], null)).success).toBe(true);
    expect(moduleDraftSchema.safeParse(oauth(['read'], 'client-1')).success).toBe(true);
    expect(moduleDraftSchema.safeParse(oauth(Array(17).fill('s'), null)).success).toBe(false);
    expect(moduleDraftSchema.safeParse(oauth(['s'.repeat(129)], null)).success).toBe(false);
    expect(moduleDraftSchema.safeParse(oauth([], '')).success).toBe(false);
    expect(moduleDraftSchema.safeParse(oauth([], 'c'.repeat(257))).success).toBe(false);
  });

  it('env_names_and_caps', () => {
    expect(moduleDraftSchema.safeParse(stdio({ env: { API_URL: 'x' } })).success).toBe(true);
    expect(moduleDraftSchema.safeParse(stdio({ env: { api_url: 'x' } })).success).toBe(false);
    expect(moduleDraftSchema.safeParse(stdio({ env: { A: 'x'.repeat(513) } })).success).toBe(false);
    const seventeen = Object.fromEntries(Array.from({ length: 17 }, (_, i) => [`V${i}`, 'x']));
    expect(moduleDraftSchema.safeParse(stdio({ env: seventeen })).success).toBe(false);
    expect(moduleDraftSchema.safeParse(stdio({ args: Array(33).fill('a') })).success).toBe(false);
    expect(moduleDraftSchema.safeParse(stdio({ secretNames: Array(9).fill('K') })).success).toBe(false);
  });

  it('module_methods_shapes', () => {
    const tool = {
      name: 'search',
      exposed: true,
      risk: 'read',
      description: 'Search notes',
    };
    const approval = {
      tools: [tool],
      permissions: none,
      sourcePolicy: 'local',
    };
    expect(installApprovalSchema.safeParse(approval).success).toBe(true);
    expect(installApprovalSchema.safeParse({ ...approval, sourcePolicy: 'maybe' }).success).toBe(false);
    expect(
      installApprovalSchema.safeParse({
        ...approval,
        tools: [{ ...tool, description: '' }],
      }).success,
    ).toBe(false);
    expect(methods['modules.install'].params.safeParse({ draft: stdio(), approval }).success).toBe(true);
    const discovered = {
      name: 'search',
      description: 'd',
      inputSchema: {},
      annotations: { readOnly: true },
      warnings: [],
      risk: 'read',
      locked: false,
    };
    expect(
      discoverySchema.safeParse({
        tools: [discovered],
        manifest: null,
        warnings: [],
      }).success,
    ).toBe(true);
    expect(
      discoverySchema.safeParse({
        tools: Array(65).fill(discovered),
        manifest: null,
        warnings: [],
      }).success,
    ).toBe(false);
    const view = {
      id: 'notes',
      kind: 'mcp_stdio',
      name: 'Notes',
      enabled: true,
      builtin: false,
      permissions: none,
      tools: [
        {
          exposedName: 'mod_notes_search',
          name: 'search',
          risk: 'read',
          pinned: 'ok',
        },
      ],
      status: 'idle',
    };
    expect(moduleViewSchema.safeParse(view).success).toBe(true);
    expect(moduleViewSchema.safeParse({ ...view, status: 'sleeping' }).success).toBe(false);
    expect(
      methods['modules.update'].params.safeParse({
        id: 'notes',
        toolRisks: { mod_notes_search: 'external' },
      }).success,
    ).toBe(true);
    expect(methods['modules.log'].result.safeParse({ lines: Array(51).fill('l') }).success).toBe(false);
  });
});
