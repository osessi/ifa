// Host of a TypeScript-function module (`dist/module-host.mjs`): `node module-host.mjs <folder>`,
// started by the supervisor inside the module's sandbox with the module's environment only.
// Reads `<folder>/module.json`, imports its entry and serves each exported function as an MCP
// tool over stdio. It holds nothing of Ifa's: no database, no vault, no brain environment.
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { Server } from '@modelcontextprotocol/sdk/server/index.js';
import { StdioServerTransport } from '@modelcontextprotocol/sdk/server/stdio.js';
import { CallToolRequestSchema, ListToolsRequestSchema } from '@modelcontextprotocol/sdk/types.js';
import { z } from 'zod';
import { modulePermissionsSchema, riskSchema } from '@ifa/protocol';

const MAX_ERROR_CHARS = 500;

/** `module.json` of a TypeScript module, as its author wrote it (risks are claims: the owner decides at install). */
const hostManifestSchema = z.object({
  name: z.string().min(1).max(60),
  version: z.string().min(1).max(32),
  entry: z.string().regex(/^[\w.-]+(\/[\w.-]+)*\.mjs$/),
  permissions: modulePermissionsSchema,
  tools: z
    .array(
      z.object({
        name: z.string().min(1).max(128),
        description: z.string().min(1).max(300),
        risk: riskSchema,
        input: z.record(z.string(), z.unknown()),
        export: z.string().regex(/^[A-Za-z_$][\w$]*$/),
        timeoutMs: z.number().int().min(1_000).max(120_000).optional(),
      }),
    )
    .max(64),
});

function fail(message: string): never {
  process.stderr.write(`module-host: ${message}\n`);
  process.exit(1);
}

const text = (t: string, isError = false) => ({ content: [{ type: 'text' as const, text: t }], ...(isError && { isError: true }) });

async function main(): Promise<void> {
  const folder = process.argv[2];
  if (!folder || !path.isAbsolute(folder)) fail('usage: module-host <absolute module folder>');
  const root = fs.realpathSync(folder);
  const parsed = hostManifestSchema.safeParse(JSON.parse(fs.readFileSync(path.join(root, 'module.json'), 'utf8')));
  if (!parsed.success) fail('invalid module.json');
  const manifest = parsed.data;
  const entry = fs.realpathSync(path.join(root, manifest.entry));
  if (!entry.startsWith(root + path.sep)) fail('entry outside the module folder');

  // stdout carries the protocol: anything a function logs goes to stderr.
  console.log = console.info = console.debug = console.warn = console.error;
  const exports = (await import(pathToFileURL(entry).href)) as Record<string, unknown>;
  const fns = new Map<string, (args: Record<string, unknown>) => unknown>();
  for (const t of manifest.tools) {
    const fn = exports[t.export];
    if (typeof fn !== 'function') fail(`export ${t.export} is not a function`);
    fns.set(t.name, fn as (args: Record<string, unknown>) => unknown);
  }

  const server = new Server({ name: manifest.name, version: manifest.version }, { capabilities: { tools: {} } });
  server.setRequestHandler(ListToolsRequestSchema, async () => ({
    tools: manifest.tools.map((t) => ({ name: t.name, description: t.description, inputSchema: { type: 'object' as const, ...t.input } })),
  }));
  server.setRequestHandler(CallToolRequestSchema, async (req) => {
    const fn = fns.get(req.params.name);
    if (!fn) return text('unknown tool', true);
    try {
      const out = await fn(req.params.arguments ?? {});
      return text(typeof out === 'string' ? out : out === undefined ? '' : (JSON.stringify(out) ?? ''));
    } catch (e) {
      return text((e instanceof Error ? e.message : String(e)).slice(0, MAX_ERROR_CHARS), true);
    }
  });
  await server.connect(new StdioServerTransport());
}

main().catch((e: unknown) => fail(e instanceof Error ? e.message.slice(0, MAX_ERROR_CHARS) : 'start failed'));
