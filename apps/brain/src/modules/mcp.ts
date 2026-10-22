import type { ChildProcessWithoutNullStreams } from 'node:child_process';
import dns from 'node:dns';
import http from 'node:http';
import https from 'node:https';
import net from 'node:net';
import { Readable } from 'node:stream';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js';
import type { Transport } from '@modelcontextprotocol/sdk/shared/transport.js';
import { ErrorCode, JSONRPCMessageSchema, McpError, ToolListChangedNotificationSchema, type JSONRPCMessage } from '@modelcontextprotocol/sdk/types.js';
import { redact } from '../log/redact.js';
import { ToolError } from '../tools/types.js';
import { isPublicAddress } from './proxy.js';
import { sandboxedSpawn } from './sandbox.js';

/** A tool as the server lists it: raw and untrusted until sanitised and pinned (`install.ts`). */
export interface RemoteTool {
  name: string;
  description: string;
  inputSchema: unknown;
  annotations: { readOnly?: boolean; destructive?: boolean };
}

export interface McpCallResult {
  isError: boolean;
  /** Text parts joined, ≤ 32 KB; untrusted. */
  text: string;
  /** Non-text parts, never passed on. */
  dropped: number;
}

/** Why a connection ended: asked (`close`, idle, LRU), the process died, or a protocol cap. */
export type CloseReason = 'closed' | 'crashed' | 'oversized_line';

const MAX_LINE = 1024 * 1024;
const MAX_TEXT = 32 * 1024;
const MAX_RESPONSE = 1024 * 1024;
const MAX_STREAM_MS = 5 * 60_000;
const START_TIMEOUT_MS = 20_000;
const STDERR_LINES = 50;
const STDERR_LINE_CHARS = 1_000;
// One past the 64 a module may have, so the review can tell « too many » apart.
const MAX_TOOLS = 65;
const MAX_PAGES = 16;

const CLIENT_INFO = { name: 'ifa', version: '0.1.0' };
// Server-written schemas are never compiled (ajv patterns can be made slow): structured output is ignored anyway.
const NO_VALIDATION = { getValidator: () => (input: unknown) => ({ valid: true as const, data: input as never, errorMessage: undefined }) };

/** stdio transport over a sandboxed child: line cap, redacted stderr ring, kill on close. */
class ChildTransport implements Transport {
  onclose?: () => void;
  onerror?: (error: Error) => void;
  onmessage?: (message: JSONRPCMessage) => void;
  reason: CloseReason = 'crashed';
  readonly stderr: string[] = [];
  private pending: Buffer = Buffer.alloc(0);
  private errPending = '';
  private exited = false;

  constructor(private readonly child: ChildProcessWithoutNullStreams) {}

  async start(): Promise<void> {
    const { child } = this;
    child.stdout.on('data', (d: Buffer) => this.read(d));
    child.stderr.setEncoding('utf8');
    child.stderr.on('data', (d: string) => this.readErr(d));
    child.stdin.on('error', () => {}); // EPIPE after a crash: reported by `close`
    child.on('error', (e) => this.onerror?.(e));
    child.on('close', () => {
      this.exited = true;
      this.signal('SIGKILL'); // what the module started dies with it
      this.onclose?.();
    });
  }

  private read(d: Buffer): void {
    this.pending = this.pending.length ? Buffer.concat([this.pending, d]) : d;
    let i;
    while ((i = this.pending.indexOf(10)) >= 0) {
      const line = this.pending.subarray(0, i);
      this.pending = this.pending.subarray(i + 1);
      if (line.length > MAX_LINE) return this.kill('oversized_line');
      this.handle(line.toString('utf8'));
    }
    if (this.pending.length > MAX_LINE) this.kill('oversized_line');
  }

  private handle(line: string): void {
    if (!line.trim()) return;
    try {
      this.onmessage?.(JSONRPCMessageSchema.parse(JSON.parse(line)));
    } catch {
      this.onerror?.(new Error('mcp: invalid message from module'));
    }
  }

  // Kept for the module journal only: redacted, never logged, never given to the model or the audit.
  private readErr(d: string): void {
    const lines = (this.errPending + d).split('\n');
    this.errPending = lines.pop() ?? '';
    if (this.errPending.length > STDERR_LINE_CHARS) lines.push(this.errPending), (this.errPending = '');
    for (const l of lines) {
      if (!l.trim()) continue;
      this.stderr.push(redact(l.slice(0, STDERR_LINE_CHARS)));
      if (this.stderr.length > STDERR_LINES) this.stderr.shift();
    }
  }

  private kill(reason: CloseReason): void {
    this.reason = reason;
    this.pending = Buffer.alloc(0);
    this.child.stdout.removeAllListeners('data');
    this.signal('SIGKILL');
  }

  /** The module's whole process group (it is spawned detached, as the group leader); the child alone otherwise. */
  private signal(sig: NodeJS.Signals): void {
    const pid = this.child.pid;
    try {
      if (pid !== undefined) return void process.kill(-pid, sig);
    } catch {
      // no such group: not spawned detached, or already gone
    }
    if (!this.exited) this.child.kill(sig);
  }

  send(message: JSONRPCMessage): Promise<void> {
    return new Promise((resolve, reject) => {
      if (this.exited) return reject(new Error('mcp: module exited'));
      this.child.stdin.write(JSON.stringify(message) + '\n', (e) => (e ? reject(e) : resolve()));
    });
  }

  async close(): Promise<void> {
    if (this.reason === 'crashed') this.reason = 'closed';
    if (this.exited) return;
    const done = new Promise((r) => this.child.once('close', r));
    this.signal('SIGTERM');
    const force = setTimeout(() => this.signal('SIGKILL'), 2_000);
    await done;
    clearTimeout(force);
  }
}

export interface StdioDeps {
  /** Default `sandboxedSpawn`; tests spawn without Seatbelt. */
  spawn?: (cmd: string, args: string[], o: { profile: string; env: Record<string, string>; cwd: string }) => ChildProcessWithoutNullStreams;
}

export type HttpAuth = () => Promise<{ name: string; value: string } | null>;

/** Status the module gets after a 401 that a fresh credential did not fix. */
export class McpAuthError extends Error {
  constructor(readonly status: 'needs_sign_in' | 'failed') {
    super('mcp: unauthorized');
    this.name = 'McpAuthError';
  }
}

export interface HttpDeps {
  /** One request to `address` (already checked) for `url`; default pins the address in Node's http(s). */
  fetch?: (url: URL, init: RequestInit, address: string) => Promise<Response>;
  /** All addresses of a host name (default: the system resolver). */
  resolve?: (host: string) => Promise<string[]>;
}

const isLoopback = (ip: string) => (net.isIPv4(ip) ? ip.startsWith('127.') : ip === '::1');

/** Node http(s) request to the checked address, with the URL's host for SNI and `Host`. */
function pinnedFetch(url: URL, init: RequestInit, address: string): Promise<Response> {
  const family = net.isIP(address);
  const lib = url.protocol === 'https:' ? https : http;
  return new Promise((resolve, reject) => {
    const req = lib.request(
      url,
      {
        method: init.method ?? 'GET',
        headers: Object.fromEntries(new Headers(init.headers)),
        signal: init.signal ?? undefined,
        lookup: (_h, o, cb) => (o.all ? cb(null, [{ address, family }]) : cb(null, address, family)),
      },
      (res) => {
        const headers = new Headers();
        for (const [k, v] of Object.entries(res.headers)) if (v !== undefined) headers.set(k, Array.isArray(v) ? v.join(', ') : v);
        const status = res.statusCode ?? 502;
        const empty = [204, 205, 304].includes(status) || init.method === 'HEAD';
        if (empty) res.resume();
        resolve(new Response(empty ? null : (Readable.toWeb(res) as ReadableStream<Uint8Array>), { status, headers }));
      },
    );
    req.on('error', reject);
    req.end(init.body == null ? undefined : String(init.body));
  });
}

/** Body stream cut at 1 MB and after 5 minutes. */
function capped(res: Response): Response {
  if (!res.body) return res;
  const stop = new AbortController();
  let size = 0;
  let ctrl!: TransformStreamDefaultController<Uint8Array>;
  const timer = setTimeout(() => {
    ctrl.error(new Error('mcp: response stream too long'));
    stop.abort();
  }, MAX_STREAM_MS);
  timer.unref();
  const cap = new TransformStream<Uint8Array, Uint8Array>({
    start: (c) => void (ctrl = c),
    transform: (chunk, c) => {
      size += chunk.byteLength;
      if (size > MAX_RESPONSE) {
        clearTimeout(timer);
        c.error(new Error('mcp: response too large'));
        stop.abort();
      } else c.enqueue(chunk);
    },
    flush: () => clearTimeout(timer),
  });
  const body = res.body.pipeThrough(cap, { signal: stop.signal });
  return new Response(body, { status: res.status, statusText: res.statusText, headers: res.headers });
}

/**
 * `fetch` for the Streamable HTTP transport of one remote module: only the configured origin
 * (https, or loopback http for a local server), every resolved address checked and the one
 * checked used, no redirect, the auth header attached here only, a 401 asked again once.
 */
export function httpFetch(
  m: { url: string; local: boolean; auth: HttpAuth; authKind?: 'key' | 'oauth' },
  deps: HttpDeps,
): (input: string | URL, init?: RequestInit) => Promise<Response> {
  const origin = new URL(m.url);
  if (!(origin.protocol === 'https:' || (m.local && origin.protocol === 'http:'))) throw new Error('mcp: https only');
  const request = deps.fetch ?? pinnedFetch;
  const resolve = deps.resolve ?? (async (h: string) => (await dns.promises.lookup(h, { all: true })).map((a) => a.address));
  let authFailed: McpAuthError | null = null;

  async function address(host: string): Promise<string> {
    const literal = host.startsWith('[') ? host.slice(1, -1) : host;
    const addrs = net.isIP(literal) ? [literal] : await resolve(literal);
    const ok = m.local ? isLoopback : isPublicAddress;
    if (addrs.length === 0 || !addrs.every(ok)) throw new Error('mcp: address refused');
    return addrs[0];
  }

  return async (input, init = {}) => {
    const url = new URL(input);
    if (url.origin !== origin.origin) throw new Error('mcp: origin refused');
    if (authFailed) throw authFailed;
    const ip = await address(url.hostname);
    for (let attempt = 0; ; attempt++) {
      const headers = new Headers(init.headers);
      const a = await m.auth();
      if (a) headers.set(a.name, a.value);
      const res = await request(url, { ...init, headers, redirect: 'error' }, ip);
      if (res.status >= 300 && res.status < 400) {
        await res.body?.cancel();
        throw new Error('mcp: redirect refused');
      }
      if (res.status !== 401) return capped(res);
      await res.body?.cancel();
      if (attempt === 1) throw (authFailed = new McpAuthError(m.authKind === 'oauth' ? 'needs_sign_in' : 'failed'));
    }
  };
}

/** One live MCP session: no client capability (no sampling, elicitation or roots); tools only. */
export class McpConnection {
  /** Server tool names the caller may run; `null` = no restriction (set by the supervisor from the pins). */
  allowed: ReadonlySet<string> | null = null;
  readonly closed: Promise<CloseReason>;
  private readonly changed = new Set<() => void>();

  private constructor(
    private readonly client: Client,
    private readonly transport: Transport,
    private readonly reason: () => CloseReason,
    readonly stderrTail: () => string[],
  ) {
    this.closed = new Promise((r) => (client.onclose = () => r(this.reason())));
    client.setNotificationHandler(ToolListChangedNotificationSchema, () => this.changed.forEach((cb) => cb()));
  }

  private static async open(transport: Transport, reason: () => CloseReason, tail: () => string[]): Promise<McpConnection> {
    const client = new Client(CLIENT_INFO, { capabilities: {}, jsonSchemaValidator: NO_VALIDATION });
    const conn = new McpConnection(client, transport, reason, tail);
    let timer: NodeJS.Timeout | undefined;
    try {
      await Promise.race([
        client.connect(transport),
        new Promise((_, reject) => (timer = setTimeout(() => reject(new Error('mcp: start timeout')), START_TIMEOUT_MS))),
      ]);
      return conn;
    } catch (e) {
      await conn.close().catch(() => {});
      if (e instanceof McpAuthError) throw e;
      throw new ToolError('module_unavailable', 'Le module n’a pas pu démarrer.');
    } finally {
      clearTimeout(timer);
    }
  }

  /** Local server under the sandbox; `env` is complete (never the brain's), secrets included. */
  static async stdio(
    m: { slug: string; command: string; args: string[]; env: Record<string, string>; profile: string; cwd: string },
    deps: StdioDeps = {},
  ): Promise<McpConnection> {
    const child = (deps.spawn ?? sandboxedSpawn)(m.command, m.args, { profile: m.profile, env: m.env, cwd: m.cwd });
    const t = new ChildTransport(child);
    return McpConnection.open(t, () => t.reason, () => [...t.stderr]);
  }

  /** Remote server over Streamable HTTP (see `httpFetch`). */
  static async http(
    m: { slug: string; url: string; local: boolean; auth: HttpAuth; authKind?: 'key' | 'oauth' },
    deps: HttpDeps = {},
  ): Promise<McpConnection> {
    const t = new StreamableHTTPClientTransport(new URL(m.url), { fetch: httpFetch(m, deps) });
    let reason: CloseReason = 'crashed';
    const close = t.close.bind(t);
    t.close = () => ((reason = 'closed'), close());
    return McpConnection.open(t, () => reason, () => []);
  }

  async listTools(): Promise<RemoteTool[]> {
    const out: RemoteTool[] = [];
    let cursor: string | undefined;
    let pages = 0;
    do {
      const page = await this.client.listTools(cursor ? { cursor } : undefined);
      for (const t of page.tools) {
        out.push({
          name: t.name,
          description: t.description ?? '',
          inputSchema: t.inputSchema,
          annotations: {
            ...(t.annotations?.readOnlyHint !== undefined && { readOnly: t.annotations.readOnlyHint }),
            ...(t.annotations?.destructiveHint !== undefined && { destructive: t.annotations.destructiveHint }),
          },
        });
      }
      cursor = page.nextCursor;
    } while (cursor && out.length < MAX_TOOLS && ++pages < MAX_PAGES);
    return out.slice(0, MAX_TOOLS);
  }

  /** Errors carry Ifa's own text only: a server's error message is untrusted and goes nowhere. */
  async call(name: string, args: Record<string, unknown>, o: { signal: AbortSignal; timeoutMs: number }): Promise<McpCallResult> {
    if (this.allowed && !this.allowed.has(name)) {
      throw new ToolError('tool_hidden', 'Cet outil a changé depuis son installation : il attend ta nouvelle approbation.');
    }
    let result;
    try {
      result = await this.client.callTool({ name, arguments: args }, undefined, {
        signal: o.signal,
        timeout: o.timeoutMs,
        maxTotalTimeout: o.timeoutMs,
      });
    } catch (e) {
      if (o.signal.aborted) throw new ToolError('cancelled', 'Appel annulé.');
      if (e instanceof McpError && e.code === ErrorCode.RequestTimeout) throw new ToolError('timeout', 'Le module n’a pas répondu à temps.');
      throw new ToolError('module_error', 'Le module a renvoyé une erreur.');
    }
    const parts = Array.isArray(result.content) ? (result.content as { type: string; text?: unknown }[]) : [];
    const texts = parts.filter((p) => p.type === 'text' && typeof p.text === 'string').map((p) => p.text as string);
    let text = texts.join('\n');
    if (Buffer.byteLength(text) > MAX_TEXT) text = Buffer.from(text).subarray(0, MAX_TEXT).toString('utf8').replace(/�$/, '');
    return { isError: result.isError === true, text, dropped: parts.length - texts.length };
  }

  onToolsChanged(cb: () => void): void {
    this.changed.add(cb);
  }

  async close(): Promise<void> {
    await this.client.close();
    await this.transport.close();
  }
}
