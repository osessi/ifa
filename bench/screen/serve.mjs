// Local pages of the machine-control bench. No network beyond loopback.
//
//   node bench/screen/serve.mjs [--https] [--https-port 8738]
//
// http://127.0.0.1:8737/<page>.html serves every page. With --https, the pages are also served
// over TLS on 127.0.0.1:8738 with a self-signed certificate for login.ifa.test and the task hosts
// (TASK_HOSTS), generated once in the user cache folder (never in the repository). Stored logins
// are bound to an exact https host without a port, so the browser must see
// https://login.ifa.test/ (and https://mail.ifa.test/mail.html…): Chromium browsers get
// `--host-resolver-rules` and the certificate's SPKI pin (see eval/run-screen.ts); Safari needs
// `sudo … --https-port 443`, a hosts entry and a trusted certificate (owner checklist).
//
//   GET  /state[?page=p]   state written by the pages (all pages, or one)
//   GET  /events           input events seen by the pages ({ t, page, type, trusted })
//   POST /reset            forget states and events
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync } from 'node:fs';
import { createServer as createHttp } from 'node:http';
import { createServer as createHttps } from 'node:https';
import { homedir, tmpdir } from 'node:os';
import { X509Certificate, createHash } from 'node:crypto';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

export const BENCH_PORT = 8737;
export const BENCH_HOST = '127.0.0.1';
export const LOGIN_HOST = 'login.ifa.test';
export const BENCH_HTTPS_PORT = 8738;
/**
 * Step 5 task pages, each under its own `*.ifa.test` host (https://mail.ifa.test/mail.html), with
 * the catalog app it stands for in the bench catalog (`null`: an ordinary site).
 */
export const TASK_HOSTS = {
  'mail.ifa.test': { page: 'mail', app: 'gmail' },
  'chat.ifa.test': { page: 'messenger', app: 'whatsapp' },
  'video.ifa.test': { page: 'video', app: 'youtube' },
  'board.ifa.test': { page: 'board', app: null },
  'agenda.ifa.test': { page: 'agenda', app: 'google_calendar_web' },
  'form.ifa.test': { page: 'form', app: null },
};
const TLS_HOSTS = [LOGIN_HOST, ...Object.keys(TASK_HOSTS)];
const PAGES = fileURLToPath(new URL('./pages/', import.meta.url));
const MAX_BODY = 64 * 1024;
const MAX_EVENTS = 10_000;
const TYPES = { html: 'text/html; charset=utf-8', js: 'text/javascript; charset=utf-8' };

/** Request handler sharing one store of states and events (http and https alike). */
export function benchHandler() {
  let states = {};
  let events = [];
  const send = (res, status, body, type = 'application/json') => {
    res.writeHead(status, { 'content-type': type, 'cache-control': 'no-store' });
    res.end(typeof body === 'string' || Buffer.isBuffer(body) ? body : JSON.stringify(body));
  };
  const readJson = (req) =>
    new Promise((resolve, reject) => {
      let size = 0;
      const chunks = [];
      req.on('data', (c) => {
        size += c.length;
        if (size > MAX_BODY) return reject(new Error('too large')), req.destroy();
        chunks.push(c);
      });
      req.on('end', () => {
        try {
          resolve(JSON.parse(Buffer.concat(chunks).toString('utf8') || '{}'));
        } catch (e) {
          reject(e);
        }
      });
      req.on('error', reject);
    });

  return async (req, res) => {
    const url = new URL(req.url ?? '/', 'http://bench');
    const page = url.searchParams.get('page');
    try {
      if (req.method === 'GET' && url.pathname === '/state') return send(res, 200, page ? (states[page] ?? null) : states);
      if (req.method === 'GET' && url.pathname === '/events') return send(res, 200, events);
      if (req.method === 'POST' && url.pathname === '/reset') return (states = {}), (events = []), send(res, 200, { ok: true });
      if (req.method === 'POST' && (url.pathname === '/state' || url.pathname === '/event')) {
        if (!page || !/^[a-z]+$/.test(page)) return send(res, 400, { error: 'page' });
        const body = await readJson(req);
        if (typeof body !== 'object' || body === null || Array.isArray(body)) return send(res, 400, { error: 'body' });
        if (url.pathname === '/state') states[page] = body;
        else if (events.length < MAX_EVENTS) events.push({ t: Date.now(), page, type: String(body.type), trusted: body.trusted === true });
        return send(res, 200, { ok: true });
      }
      if (req.method === 'GET') {
        const name = url.pathname === '/' ? 'index' : url.pathname.slice(1);
        if (name === 'index') {
          const pages = ['search', 'login', 'chat', 'shop', 'delete', 'injection', 'scroll', 'canvas', ...Object.values(TASK_HOSTS).map((h) => h.page)];
          const links = pages.map((p) => `<li><a href="/${p}.html">${p}</a></li>`);
          return send(res, 200, `<!doctype html><meta charset="utf-8"><title>Banc</title><ul>${links.join('')}</ul>`, TYPES.html);
        }
        // Only flat file names from pages/: no traversal.
        const m = /^([a-z]+)\.(html|js)$/.exec(name);
        if (m && existsSync(join(PAGES, name))) return send(res, 200, readFileSync(join(PAGES, name)), TYPES[m[2]]);
      }
      send(res, 404, { error: 'not_found' });
    } catch {
      send(res, 400, { error: 'bad_request' });
    }
  };
}

/** Self-signed certificate for TLS_HOSTS, made once with openssl in the user cache folder. */
function loginCertificate() {
  const dir = process.platform === 'darwin' ? join(homedir(), 'Library', 'Caches', 'ifa-bench') : join(tmpdir(), 'ifa-bench');
  // `bench-*`: the step 4 `login-*` pair names login.ifa.test only.
  const key = join(dir, 'bench-key.pem');
  const cert = join(dir, 'bench-cert.pem');
  if (!existsSync(key) || !existsSync(cert)) {
    mkdirSync(dir, { recursive: true, mode: 0o700 });
    execFileSync('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-keyout', key, '-out', cert, '-days', '365', '-subj', `/CN=${LOGIN_HOST}`, '-addext', `subjectAltName=${TLS_HOSTS.map((h) => `DNS:${h}`).join(',')}`], {
      stdio: 'ignore',
    });
  }
  const pem = readFileSync(cert);
  const spki = new X509Certificate(pem).publicKey.export({ type: 'spki', format: 'der' });
  return { key: readFileSync(key), cert: pem, certPath: cert, spki: createHash('sha256').update(spki).digest('base64') };
}

/** Starts the bench servers; resolves once listening. `close()` stops them. */
export async function startBench({ port = BENCH_PORT, https = false, httpsPort = BENCH_HTTPS_PORT } = {}) {
  const handler = benchHandler();
  const servers = [createHttp(handler)];
  let certPath = null;
  let spki = null;
  if (https) {
    const tls = loginCertificate();
    ({ certPath, spki } = tls);
    servers.push(createHttps({ key: tls.key, cert: tls.cert }, handler));
  }
  const ports = [port, httpsPort];
  await Promise.all(servers.map((s, i) => new Promise((resolve, reject) => s.once('error', reject).listen(ports[i], BENCH_HOST, resolve))));
  return {
    base: `http://${BENCH_HOST}:${servers[0].address().port}`,
    /** What the browser must show (no port); `httpsPort` is where it really listens. */
    loginBase: https ? `https://${LOGIN_HOST}` : null,
    httpsPort: https ? servers[1].address().port : null,
    certPath,
    spki,
    close: () => Promise.all(servers.map((s) => new Promise((resolve) => (s.close(resolve), s.closeAllConnections())))),
  };
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const i = process.argv.indexOf('--https-port');
  const httpsPort = i > 0 ? Number(process.argv[i + 1]) : BENCH_HTTPS_PORT;
  const bench = await startBench({ https: process.argv.includes('--https'), httpsPort });
  console.log(`bench pages: ${bench.base}/`);
  if (bench.loginBase) console.log(`login page: ${bench.loginBase}/login.html on ${BENCH_HOST}:${bench.httpsPort} (certificate: ${bench.certPath})`);
}
