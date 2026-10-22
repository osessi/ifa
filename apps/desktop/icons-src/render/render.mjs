// Renders the app icon master `icons-src/ifa.png` from the three.js scene in this folder, in
// headless Chromium (software WebGL). Then `node scripts/gen-icons.mjs` builds the platform files.
//
// The renderer is not an app dependency: install it once in any scratch folder, then pass it.
//   npm i --prefix <scratch> playwright-core@1.52.0
//   npx --prefix <scratch> playwright-core install chromium-headless-shell
//   node apps/desktop/icons-src/render/render.mjs <scratch>
// three comes from the app's own pinned dependency (apps/desktop/node_modules/three).
import { createRequire } from 'node:module';
import { createReadStream, existsSync, statSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import { dirname, extname, join, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const deps = process.argv[2];
if (!deps) throw new Error('usage: node render.mjs <folder where playwright-core is installed>');
const { chromium } = createRequire(join(resolve(deps), 'node_modules', '_'))('playwright-core');

const here = dirname(fileURLToPath(import.meta.url));
const three = join(here, '..', '..', 'node_modules', 'three');
const TYPES = { '.html': 'text/html', '.js': 'text/javascript' };

const server = http
  .createServer((req, res) => {
    const url = decodeURIComponent(new URL(req.url, 'http://local').pathname);
    const [root, rest] = url.startsWith('/three/') ? [three, url.slice(7)] : [here, url.slice(1) || 'index.html'];
    const file = resolve(root, rest);
    if (!file.startsWith(root + sep) || !existsSync(file) || statSync(file).isDirectory()) {
      res.writeHead(404);
      return res.end();
    }
    res.writeHead(200, { 'content-type': TYPES[extname(file)] ?? 'application/octet-stream' });
    createReadStream(file).pipe(res);
  })
  .listen(0, '127.0.0.1');
await new Promise((ok) => server.once('listening', ok));

const browser = await chromium.launch({ args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader'] });
try {
  const page = await browser.newPage();
  page.on('pageerror', (e) => {
    throw e;
  });
  await page.goto(`http://127.0.0.1:${server.address().port}/`, { waitUntil: 'commit' });
  await page.waitForFunction('typeof window.__png === "string"', null, { timeout: 300_000 });
  const png = Buffer.from((await page.evaluate('window.__png')).split(',')[1], 'base64');
  writeFileSync(join(here, '..', 'ifa.png'), png);
  console.log('wrote icons-src/ifa.png');
} finally {
  await browser.close();
  server.close();
}
