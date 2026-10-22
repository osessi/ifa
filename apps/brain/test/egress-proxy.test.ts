import net from 'node:net';
import http from 'node:http';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { EgressProxy, hostAllowed, isPublicAddress } from '../src/modules/proxy.js';

/** Fake DNS: every name the tests use, nothing real. */
const DNS: Record<string, string[]> = {
  'api.example.com': ['93.184.216.34'],
  'a.b.example.org': ['93.184.216.35'],
  'example.org': ['93.184.216.36'],
  'lan.example.com': ['192.168.1.2'],
  'mixed.example.com': ['93.184.216.37', '10.1.2.3'],
  'xn--caf-dma.example.com': ['93.184.216.38'],
  'plain.example.com': ['93.184.216.39'],
};

let upstream: net.Server;
let httpUpstream: http.Server;
let upstreamPort: number;
let httpUpstreamPort: number;
let proxy: EgressProxy;
let proxyPort: number;
let connects: Array<[string, number]>;
let refused: string[];

beforeEach(async () => {
  upstream = net.createServer((s) => s.on('data', (d) => s.write(`echo:${d}`)));
  await new Promise<void>((r) => upstream.listen(0, '127.0.0.1', r));
  upstreamPort = (upstream.address() as net.AddressInfo).port;
  httpUpstream = http.createServer((req, res) => {
    res.end(`host=${req.headers.host} path=${req.url} auth=${req.headers['proxy-authorization'] ?? 'none'}`);
  });
  await new Promise<void>((r) => httpUpstream.listen(0, '127.0.0.1', r));
  httpUpstreamPort = (httpUpstream.address() as net.AddressInfo).port;
  connects = [];
  refused = [];
  proxy = new EgressProxy({
    resolve: async (host) => DNS[host] ?? [],
    connect: (ip, port) => {
      connects.push([ip, port]);
      return net.connect(port === 80 ? httpUpstreamPort : upstreamPort, '127.0.0.1');
    },
    onRefused: (_token, host) => refused.push(host),
  });
  proxyPort = await proxy.start();
  proxy.allow('tokA', { hosts: ['api.example.com', '*.example.org', 'lan.example.com', 'mixed.example.com', 'café.example.com', 'plain.example.com'] });
  proxy.allow('tokB', { hosts: ['other.example.net'] });
});

afterEach(async () => {
  await proxy.close();
  await new Promise((r) => upstream.close(r));
  await new Promise((r) => httpUpstream.close(r));
});

const basic = (token: string) => 'Basic ' + Buffer.from(`ifa:${token}`).toString('base64');

/** Sends a CONNECT and resolves with the status code and the open socket. */
function connectVia(target: string, token: string | null): Promise<{ status: number; socket: net.Socket }> {
  return new Promise((resolve, reject) => {
    const socket = net.connect(proxyPort, '127.0.0.1');
    let buf = '';
    socket.on('error', reject);
    socket.on('data', function onData(d) {
      buf += d.toString();
      const end = buf.indexOf('\r\n\r\n');
      if (end < 0) return;
      socket.off('data', onData);
      resolve({ status: Number(buf.split(' ')[1]), socket });
    });
    const auth = token === null ? '' : `Proxy-Authorization: ${basic(token)}\r\n`;
    socket.write(`CONNECT ${target} HTTP/1.1\r\nHost: ${target}\r\n${auth}\r\n`);
  });
}

async function statusOf(target: string, token: string | null = 'tokA') {
  const { status, socket } = await connectVia(target, token);
  socket.destroy();
  return status;
}

describe('EgressProxy', () => {
  it('allowed_host_tunnels', async () => {
    const { status, socket } = await connectVia('api.example.com:443', 'tokA');
    expect(status).toBe(200);
    const reply = await new Promise<string>((r) => {
      socket.once('data', (d) => r(d.toString()));
      socket.write('ping');
    });
    expect(reply).toBe('echo:ping');
    socket.destroy();
  });

  it('subdomain_wildcard_rule', async () => {
    expect(await statusOf('a.b.example.org:443')).toBe(200);
    // `*.example.org` covers subdomains only, not the apex.
    expect(await statusOf('example.org:443')).toBe(403);
  });

  it('idna host matches its unicode rule', async () => {
    expect(await statusOf('xn--caf-dma.example.com:443')).toBe(200);
    expect(await statusOf('API.Example.COM:443')).toBe(200);
  });

  it('unlisted_host_refused_403', async () => {
    expect(await statusOf('evil.example.com:443')).toBe(403);
    expect(refused).toContain('evil.example.com');
    expect(connects).toEqual([]);
  });

  it('proxy_refuses_private_and_literal_ips', async () => {
    proxy.allow('tokAny', 'any');
    for (const t of ['10.0.0.5:443', '[::1]:443', '169.254.169.254:443', 'localhost:443', 'lan.example.com:443', 'mixed.example.com:443']) {
      expect(await statusOf(t, 'tokAny'), t).toBe(403);
    }
    expect(connects).toEqual([]);
    expect(await statusOf('api.example.com:443', 'tokAny')).toBe(200);
  });

  it('proxy_token_scoped_to_module', async () => {
    expect(await statusOf('other.example.net:443', 'tokA')).toBe(403);
    expect(await statusOf('api.example.com:443', 'tokB')).toBe(403);
    expect(await statusOf('api.example.com:443', null)).toBe(407);
    expect(await statusOf('api.example.com:443', 'nope')).toBe(407);
    proxy.revoke('tokA');
    expect(await statusOf('api.example.com:443', 'tokA')).toBe(407);
  });

  it('connects_to_checked_address', async () => {
    let calls = 0;
    const flip = new EgressProxy({
      // A rebinding resolver: public on the first answer, loopback afterwards.
      resolve: async () => (calls++ === 0 ? ['93.184.216.34'] : ['127.0.0.1']),
      connect: (ip, port) => {
        connects.push([ip, port]);
        return net.connect(upstreamPort, '127.0.0.1');
      },
    });
    const port = await flip.start();
    flip.allow('t', 'any');
    const socket = net.connect(port, '127.0.0.1');
    const status = await new Promise<number>((r) => {
      socket.once('data', (d) => r(Number(d.toString().split(' ')[1])));
      socket.write(`CONNECT api.example.com:443 HTTP/1.1\r\nProxy-Authorization: ${basic('t')}\r\n\r\n`);
    });
    socket.destroy();
    await flip.close();
    expect(status).toBe(200);
    expect(calls).toBe(1);
    expect(connects).toEqual([['93.184.216.34', 443]]);
  });

  it('port_other_than_443_refused', async () => {
    expect(await statusOf('api.example.com:22')).toBe(403);
    expect(await statusOf('api.example.com:80')).toBe(403);
    expect(connects).toEqual([]);
  });

  it('plain http forwarded on port 80 only, credentials stripped', async () => {
    const get = (url: string) =>
      new Promise<{ status: number; body: string }>((resolve, reject) => {
        const req = http.request(
          { host: '127.0.0.1', port: proxyPort, path: url, headers: { 'proxy-authorization': basic('tokA') } },
          (res) => {
            let body = '';
            res.on('data', (d) => (body += d));
            res.on('end', () => resolve({ status: res.statusCode ?? 0, body }));
          },
        );
        req.on('error', reject);
        req.end();
      });
    const ok = await get('http://plain.example.com/x?y=1');
    expect(ok.status).toBe(200);
    expect(ok.body).toBe('host=plain.example.com path=/x?y=1 auth=none');
    expect(connects).toEqual([['93.184.216.39', 80]]);
    expect((await get('http://plain.example.com:8080/')).status).toBe(403);
    expect((await get('http://evil.example.com/')).status).toBe(403);
  });

  it('credentials must be ifa:<token>', async () => {
    const raw = async (cred: string) => {
      const socket = net.connect(proxyPort, '127.0.0.1');
      const status = await new Promise<number>((r) => {
        socket.once('data', (d) => r(Number(d.toString().split(' ')[1])));
        socket.write(`CONNECT api.example.com:443 HTTP/1.1\r\nProxy-Authorization: Basic ${Buffer.from(cred).toString('base64')}\r\n\r\n`);
      });
      socket.destroy();
      return status;
    };
    expect(await raw('tokA')).toBe(407);
    expect(await raw('bob:tokA')).toBe(407);
    expect(await raw('ifa:tokA')).toBe(200);
  });

  it('revoke or narrowing during the lookup never opens the upstream', async () => {
    let release: () => void = () => {};
    let looked: () => void = () => {};
    const gate = () => {
      const lookup = new Promise<void>((r) => (looked = r));
      const done = new Promise<void>((r) => (release = r));
      return { lookup, done };
    };
    let g = gate();
    const slow = new EgressProxy({
      resolve: async () => {
        looked();
        await g.done;
        return ['93.184.216.34'];
      },
      connect: (ip, port) => {
        connects.push([ip, port]);
        return net.connect(port === 80 ? httpUpstreamPort : upstreamPort, '127.0.0.1');
      },
    });
    const port = await slow.start();
    const send = (raw: string) => {
      const socket = net.connect(port, '127.0.0.1');
      const reply = new Promise<string>((r) => {
        let buf = '';
        socket.on('data', (d) => (buf += d));
        socket.on('close', () => r(buf));
        socket.on('error', () => r(buf));
      });
      socket.write(raw);
      return { socket, reply };
    };
    const connectReq = `CONNECT api.example.com:443 HTTP/1.1\r\nProxy-Authorization: ${basic('t')}\r\n\r\n`;
    const getReq = `GET http://api.example.com/ HTTP/1.1\r\nHost: api.example.com\r\nProxy-Authorization: ${basic('t')}\r\nConnection: close\r\n\r\n`;
    try {
      for (const raw of [connectReq, getReq]) {
        for (const change of [() => slow.revoke('t'), () => slow.allow('t', { hosts: ['other.example.net'] })]) {
          slow.allow('t', { hosts: ['api.example.com'] });
          g = gate();
          const { socket, reply } = send(raw);
          await g.lookup;
          change();
          release();
          const text = await Promise.race([reply, new Promise<string>((r) => setTimeout(() => r('timeout'), 1000))]);
          socket.destroy();
          expect(text.startsWith('HTTP/1.1 200'), text).toBe(false);
          expect(connects).toEqual([]);
        }
      }
    } finally {
      await slow.close();
    }
  });

  it('hop-by-hop headers are stripped both ways', async () => {
    let seen = '';
    const rawUp = net.createServer((s) =>
      s.on('data', (d) => {
        seen += d;
        if (!seen.includes('\r\n\r\n')) return;
        s.end('HTTP/1.1 200 OK\r\nConnection: x-up-hop\r\nX-Up-Hop: 1\r\nKeep-Alive: timeout=5\r\nX-Up-End: 1\r\nContent-Length: 2\r\n\r\nok');
      }),
    );
    await new Promise<void>((r) => rawUp.listen(0, '127.0.0.1', r));
    const p = new EgressProxy({
      resolve: async () => ['93.184.216.34'],
      connect: () => net.connect((rawUp.address() as net.AddressInfo).port, '127.0.0.1'),
    });
    const port = await p.start();
    p.allow('t', 'any');
    try {
      const res = await new Promise<http.IncomingMessage>((resolve, reject) => {
        const req = http.request({
          host: '127.0.0.1',
          port,
          path: 'http://api.example.com/',
          headers: { 'proxy-authorization': basic('t'), connection: 'x-down-hop', 'x-down-hop': '1', 'x-down-end': '1', te: 'trailers' },
        }, resolve);
        req.on('error', reject);
        req.end();
      });
      res.resume();
      expect(res.headers['x-up-end']).toBe('1');
      expect(res.headers['x-up-hop']).toBeUndefined();
      const lower = seen.toLowerCase();
      expect(lower).toContain('x-down-end: 1');
      expect(lower).not.toContain('x-down-hop');
      expect(lower).not.toContain('te: trailers');
    } finally {
      await p.close();
      await new Promise((r) => rawUp.close(r));
    }
  });

  it('caps concurrent tunnels per module', async () => {
    const open = [];
    for (let i = 0; i < 32; i++) open.push(await connectVia('api.example.com:443', 'tokA'));
    expect(open.every((o) => o.status === 200)).toBe(true);
    expect(await statusOf('api.example.com:443')).toBe(429);
    open.forEach((o) => o.socket.destroy());
  });
});

describe('hostAllowed / isPublicAddress', () => {
  it('matches exact and wildcard hosts, never literals or localhost', () => {
    expect(hostAllowed('api.example.com', { hosts: ['api.example.com'] })).toBe(true);
    expect(hostAllowed('api.example.com.', { hosts: ['api.example.com'] })).toBe(true);
    expect(hostAllowed('x.api.example.com', { hosts: ['api.example.com'] })).toBe(false);
    expect(hostAllowed('x.example.com', { hosts: ['*.example.com'] })).toBe(true);
    expect(hostAllowed('badexample.com', { hosts: ['*.example.com'] })).toBe(false);
    expect(hostAllowed('anything.io', 'any')).toBe(true);
    for (const h of ['10.0.0.5', '::1', '[::1]', 'localhost', 'a.localhost', '', '8.8.8.8']) {
      expect(hostAllowed(h, 'any'), h).toBe(false);
    }
  });

  it('classifies addresses', () => {
    for (const ip of ['93.184.216.34', '8.8.8.8', '2606:4700::1111']) expect(isPublicAddress(ip), ip).toBe(true);
    for (const ip of [
      '10.0.0.5', '172.16.0.1', '192.168.1.2', '100.64.0.1', '127.0.0.1', '169.254.169.254', '0.0.0.0',
      '224.0.0.1', '255.255.255.255', '::1', '::', 'fc00::1', 'fd12::1', 'fe80::1', 'ff02::1',
      '::ffff:10.0.0.1', '::ffff:127.0.0.1', '64:ff9b::a00:1', 'not-an-ip',
    ]) {
      expect(isPublicAddress(ip), ip).toBe(false);
    }
  });
});
