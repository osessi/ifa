import { createHash, timingSafeEqual } from 'node:crypto';
import dns from 'node:dns';
import http from 'node:http';
import net from 'node:net';
import { domainToASCII } from 'node:url';

export type HostRule = 'any' | { hosts: string[] };

const IDLE_MS = 60_000;
const MAX_TUNNELS = 32;

const PRIVATE_V4 = new net.BlockList();
for (const [a, n] of [
  ['0.0.0.0', 8], ['10.0.0.0', 8], ['100.64.0.0', 10], ['127.0.0.0', 8], ['169.254.0.0', 16], ['172.16.0.0', 12],
  ['192.0.0.0', 24], ['192.0.2.0', 24], ['192.168.0.0', 16], ['198.18.0.0', 15], ['198.51.100.0', 24],
  ['203.0.113.0', 24], ['224.0.0.0', 4], ['240.0.0.0', 4],
] as const) PRIVATE_V4.addSubnet(a, n, 'ipv4');
const GLOBAL_V6 = new net.BlockList();
GLOBAL_V6.addSubnet('2000::', 3, 'ipv6');
// Inside 2000::/3 but documentation, Teredo or 6to4 (which can embed a private IPv4).
const SPECIAL_V6 = new net.BlockList();
for (const [a, n] of [['2001:db8::', 32], ['2001::', 32], ['2002::', 16]] as const) SPECIAL_V6.addSubnet(a, n, 'ipv6');

/** Public unicast only: no loopback, RFC 1918, CGNAT, ULA, link-local, multicast, reserved or mapped addresses. */
export function isPublicAddress(ip: string): boolean {
  const v = net.isIP(ip);
  if (v === 4) return !PRIVATE_V4.check(ip, 'ipv4');
  if (v === 6) return GLOBAL_V6.check(ip, 'ipv6') && !SPECIAL_V6.check(ip, 'ipv6');
  return false;
}

/** Lower-case ASCII (IDNA) host name, or null for IP literals, localhost and invalid names. */
function normalizeHost(host: string): string | null {
  let h = host.trim().toLowerCase();
  if (h.startsWith('[') && h.endsWith(']')) h = h.slice(1, -1);
  if (h.endsWith('.')) h = h.slice(0, -1);
  if (!h || net.isIP(h)) return null;
  const a = domainToASCII(h);
  // The URL host parser turns numeric forms such as `0x7f.1` into an IPv4 literal.
  if (!a || net.isIP(a) || a === 'localhost' || a.endsWith('.localhost')) return null;
  return a;
}

/** Exact host or `*.domain` (subdomains only) against the owner's rule. */
export function hostAllowed(host: string, rule: HostRule): boolean {
  const h = normalizeHost(host);
  if (!h) return false;
  if (rule === 'any') return true;
  return rule.hosts.some((r) => {
    if (r.startsWith('*.')) {
      const suffix = normalizeHost(r.slice(2));
      return suffix !== null && h.endsWith('.' + suffix);
    }
    return normalizeHost(r) === h;
  });
}

// RFC 9110 §7.6.1 connection-specific fields, never forwarded (plus the proxy credentials).
const HOP_BY_HOP = ['connection', 'keep-alive', 'proxy-connection', 'proxy-authenticate', 'proxy-authorization', 'te', 'trailer', 'transfer-encoding', 'upgrade'];

/** Copy of `h` without hop-by-hop fields, including those the Connection header names. */
function endToEnd(h: http.IncomingHttpHeaders): http.IncomingHttpHeaders {
  const named = String(h.connection ?? '').split(',').map((n) => n.trim().toLowerCase());
  const out = { ...h };
  for (const k of [...HOP_BY_HOP, ...named]) delete out[k];
  return out;
}

const digest = (s: string) => createHash('sha256').update(s).digest();

export interface EgressProxyDeps {
  /** All addresses of a host name (default: the system resolver). */
  resolve?: (host: string) => Promise<string[]>;
  /** Opens the upstream connection to the address that was checked. */
  connect?: (ip: string, port: number) => net.Socket;
  /** Counter hook for refused hosts (the module journal shows « hôte refusé »). */
  onRefused?: (token: string, host: string) => void;
}

interface Grant {
  rule: HostRule;
  digest: Buffer;
  open: Set<{ destroy(): void }>;
}

/** HTTP egress proxy on 127.0.0.1 for sandboxed modules: one token per module, owner-approved hosts only. */
export class EgressProxy {
  private readonly grants = new Map<string, Grant>();
  private readonly sockets = new Set<net.Socket>();
  private readonly server = http.createServer((req, res) => void this.forward(req, res));
  private readonly resolve: (host: string) => Promise<string[]>;
  private readonly connect: (ip: string, port: number) => net.Socket;

  constructor(private readonly deps: EgressProxyDeps = {}) {
    this.resolve = deps.resolve ?? (async (h) => (await dns.promises.lookup(h, { all: true })).map((a) => a.address));
    this.connect = deps.connect ?? ((ip, port) => net.connect(port, ip));
    this.server.on('connection', (s: net.Socket) => {
      this.sockets.add(s);
      s.on('close', () => this.sockets.delete(s));
    });
    this.server.on('connect', (req: http.IncomingMessage, client: net.Socket, head: Buffer) => void this.tunnel(req, client, head));
  }

  start(): Promise<number> {
    return new Promise((resolve, reject) => {
      this.server.once('error', reject);
      this.server.listen(0, '127.0.0.1', () => resolve((this.server.address() as net.AddressInfo).port));
    });
  }

  allow(token: string, rule: HostRule): void {
    this.grants.set(token, { rule, digest: digest(token), open: this.grants.get(token)?.open ?? new Set() });
  }

  revoke(token: string): void {
    const g = this.grants.get(token);
    this.grants.delete(token);
    g?.open.forEach((c) => c.destroy());
  }

  async close(): Promise<void> {
    this.sockets.forEach((s) => s.destroy());
    for (const g of this.grants.values()) g.open.forEach((c) => c.destroy());
    await new Promise((r) => this.server.close(r));
  }

  /** Constant-time token lookup from `Proxy-Authorization: Basic base64(ifa:<token>)`. */
  private auth(req: http.IncomingMessage): [string, Grant] | null {
    const m = /^Basic\s+([A-Za-z0-9+/=]+)$/i.exec(req.headers['proxy-authorization'] ?? '');
    if (!m) return null;
    const cred = Buffer.from(m[1], 'base64').toString();
    if (!cred.startsWith('ifa:')) return null;
    const token = cred.slice(4);
    const d = digest(token);
    let found: [string, Grant] | null = null;
    for (const entry of this.grants) if (timingSafeEqual(entry[1].digest, d)) found = entry;
    return found;
  }

  /** Checks rule, port and every resolved address; returns the address to connect to, or an HTTP status. */
  private async check(token: string, g: Grant, host: string, port: number, wanted: number): Promise<string | number> {
    const name = normalizeHost(host);
    if (port !== wanted || !name || !hostAllowed(name, g.rule)) return this.refuse(token, host);
    let addrs: string[];
    try {
      addrs = await this.resolve(name);
    } catch {
      return 502;
    }
    if (addrs.length === 0 || !addrs.every(isPublicAddress)) return this.refuse(token, host);
    // Connect to the checked address, never a second lookup (DNS rebinding).
    return addrs[0];
  }

  private refuse(token: string, host: string): number {
    this.deps.onRefused?.(token, host);
    return 403;
  }

  private async tunnel(req: http.IncomingMessage, client: net.Socket, head: Buffer): Promise<void> {
    client.on('error', () => client.destroy());
    const fail = (status: number) =>
      client.end(
        `HTTP/1.1 ${status} ${http.STATUS_CODES[status]}\r\n` +
          (status === 407 ? 'Proxy-Authenticate: Basic realm="ifa"\r\n' : '') +
          'Content-Length: 0\r\nConnection: close\r\n\r\n',
      );
    const a = this.auth(req);
    if (!a) return void fail(407);
    const [token, g] = a;
    const m = /^(\[[0-9a-fA-F:.]+\]|[^\s:/@[\]]+):(\d{1,5})$/.exec(req.url ?? '');
    if (!m) return void fail(400);
    if (g.open.size >= MAX_TUNNELS) return void fail(429);
    g.open.add(client); // reserve the slot before the lookup
    client.on('close', () => g.open.delete(client));
    const ip = await this.check(token, g, m[1], Number(m[2]), 443);
    if (typeof ip === 'number') {
      g.open.delete(client);
      return void fail(ip);
    }
    if (client.destroyed) return;
    // Revoked or narrowed during the lookup: the old verdict no longer holds.
    if (this.grants.get(token) !== g) {
      g.open.delete(client);
      return void fail(403);
    }
    const upstream = this.connect(ip, Number(m[2]));
    let connected = false;
    upstream.on('error', () => (connected ? client.destroy() : fail(502)));
    upstream.on('close', () => client.destroy());
    client.on('close', () => upstream.destroy());
    for (const s of [client, upstream]) s.setTimeout(IDLE_MS, () => s.destroy());
    upstream.once('connect', () => {
      connected = true;
      client.write('HTTP/1.1 200 Connection Established\r\n\r\n');
      if (head.length) upstream.write(head);
      upstream.pipe(client);
      client.pipe(upstream);
    });
  }

  private async forward(req: http.IncomingMessage, res: http.ServerResponse): Promise<void> {
    const fail = (status: number) => {
      if (status === 407) res.setHeader('Proxy-Authenticate', 'Basic realm="ifa"');
      res.writeHead(status, { 'Content-Length': 0, Connection: 'close' }).end();
    };
    const a = this.auth(req);
    if (!a) return fail(407);
    const [token, g] = a;
    let url: URL;
    try {
      url = new URL(req.url ?? '');
    } catch {
      return fail(400);
    }
    if (url.protocol !== 'http:' || url.username || url.password) return fail(400);
    if (g.open.size >= MAX_TUNNELS) return fail(429);
    const slot: { destroy(): void } = { destroy: () => req.destroy() };
    g.open.add(slot);
    res.on('close', () => g.open.delete(slot));
    const ip = await this.check(token, g, url.hostname, url.port ? Number(url.port) : 80, 80);
    if (typeof ip === 'number') return fail(ip);
    if (req.destroyed || res.destroyed) return;
    if (this.grants.get(token) !== g) return fail(403);
    const headers = endToEnd(req.headers);
    headers.host = url.host; // the checked host, whatever the client sent
    const up = http.request(
      { method: req.method, path: url.pathname + url.search, headers, createConnection: () => this.connect(ip, 80) },
      (ures) => {
        res.writeHead(ures.statusCode ?? 502, endToEnd(ures.headers));
        ures.pipe(res);
      },
    );
    slot.destroy = () => up.destroy();
    up.setTimeout(IDLE_MS, () => up.destroy());
    up.on('error', () => (res.headersSent ? res.destroy() : fail(502)));
    req.pipe(up);
  }
}
