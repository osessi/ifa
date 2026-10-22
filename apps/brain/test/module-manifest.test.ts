import { describe, expect, it } from 'vitest';
import { MODULE_SLUG_RE } from '@ifa/protocol';
import { exposedName, moduleManifestSchema, toolHash } from '../src/modules/manifest.js';
import { MODULE_SLUG_RE as SECRETS_SLUG_RE } from '../src/secrets/providers.js';

const tool = (over: Record<string, unknown> = {}) => ({
  name: 'send',
  exposedName: 'mod_mail_send',
  description: 'Sends a mail.',
  risk: 'external',
  inputSchema: { type: 'object' },
  hash: 'a'.repeat(64),
  ...over,
});
const manifest = (over: Record<string, unknown> = {}) => ({
  id: 'mail',
  name: 'Mail',
  version: '1.0.0',
  kind: 'mcp_stdio',
  permissions: { network: 'none', read: [], write: [] },
  tools: [tool()],
  ...over,
});

describe('module manifests', () => {
  it('exposed_name_sanitised_and_unique', () => {
    expect(exposedName('mail', 'Send Email!', new Set())).toBe('mod_mail_send_email');
    expect(exposedName('mail', 'a--b  c', new Set())).toBe('mod_mail_a_b_c');
    const long = exposedName('mail', 'x'.repeat(80), new Set());
    expect(long).toHaveLength(64);
    expect(long.startsWith('mod_mail_x')).toBe(true);
    expect(exposedName('mail', 'Send Email', new Set(['mod_mail_send_email']))).toBe('mod_mail_send_email_2');
    expect(exposedName('mail', 'send email', new Set(['mod_mail_send_email', 'mod_mail_send_email_2']))).toBe('mod_mail_send_email_3');
    const taken = new Set([long]);
    const second = exposedName('mail', 'x'.repeat(80), taken);
    expect(second).toHaveLength(64);
    expect(second.endsWith('_2')).toBe(true);
    expect(exposedName('mail', '!!!', new Set())).toBe('mod_mail_tool');
    expect(() => exposedName('Bad-Slug', 'x', new Set())).toThrow();
    // Every result is a valid tool name.
    for (const n of [long, second, exposedName('mail', 'Ünïcode 名前', new Set())]) expect(n).toMatch(/^[a-z][a-z0-9_]{0,63}$/);
  });

  it('tool_hash_stable_under_key_order', () => {
    const a = toolHash({ name: 'n', description: 'd', inputSchema: { type: 'object', properties: { x: { type: 'string', title: 'X' } } } });
    const b = toolHash({ description: 'd', inputSchema: { properties: { x: { title: 'X', type: 'string' } }, type: 'object' }, name: 'n' });
    expect(a).toBe(b);
    expect(a).toMatch(/^[0-9a-f]{64}$/);
    expect(toolHash({ name: 'n', description: 'd2', inputSchema: {} })).not.toBe(toolHash({ name: 'n', description: 'd', inputSchema: {} }));
  });

  it('manifest_rejects_bad_slug_and_caps', () => {
    const ok = moduleManifestSchema.parse(manifest());
    expect(ok.tools[0].timeoutMs).toBe(30_000);
    for (const bad of [
      manifest({ id: 'Mail' }),
      manifest({ id: 'm' }),
      manifest({ id: 'a'.repeat(17) }),
      manifest({ version: 'v'.repeat(33) }),
      manifest({ kind: 'native' }),
      manifest({ tools: Array.from({ length: 65 }, (_, i) => tool({ name: `t${i}`, exposedName: `mod_mail_t${i}` })) }),
      manifest({ tools: [tool({ name: '' })] }),
      manifest({ tools: [tool({ name: 'n'.repeat(129) })] }),
      manifest({ tools: [tool({ description: '' })] }),
      manifest({ tools: [tool({ description: 'd'.repeat(301) })] }),
      manifest({ tools: [tool({ timeoutMs: 999 })] }),
      manifest({ tools: [tool({ timeoutMs: 120_001 })] }),
      manifest({ tools: [tool({ hash: 'nothex' })] }),
      manifest({ tools: [tool({ risk: 'whatever' })] }),
      manifest({ tools: [tool({ exposedName: 'mod_other_send' })] }),
      manifest({ tools: [tool(), tool()] }),
      manifest({ permissions: { network: { hosts: Array.from({ length: 17 }, (_, i) => `h${i}.example`) }, read: [], write: [] } }),
    ]) {
      expect(moduleManifestSchema.safeParse(bad).success, JSON.stringify(bad).slice(0, 120)).toBe(false);
    }
    expect(moduleManifestSchema.safeParse(manifest({ tools: Array.from({ length: 64 }, (_, i) => tool({ name: `t${i}`, exposedName: `mod_mail_t${i}` })) })).success).toBe(true);
  });

  it('one slug rule shared with the vault names', () => {
    expect(SECRETS_SLUG_RE).toBe(MODULE_SLUG_RE);
  });
});
