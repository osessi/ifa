// Regenerates every app icon from the rendered 1024 px master `icons-src/ifa.png` (made by
// `icons-src/render/render.mjs`), offline, with the Tauri CLI's own resizer:
// `node scripts/gen-icons.mjs`. Keeps only the desktop files (macOS icns,
// Windows ico, Linux pngs); the mobile and Windows Store sets are not shipped.
// `icon.icns` bytes differ between runs from the same images, so a regeneration always shows a diff.
import { execFileSync } from 'node:child_process';
import { readdirSync, rmSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const desktop = join(dirname(fileURLToPath(import.meta.url)), '..', 'apps', 'desktop');
const out = join(desktop, 'src-tauri', 'icons');
// `tray/` holds the menu bar icons made by gen-tray-icons.mjs.
const KEEP = new Set(['32x32.png', '128x128.png', '128x128@2x.png', 'icon.png', 'icon.icns', 'icon.ico', 'tray']);

execFileSync('pnpm', ['exec', 'tauri', 'icon', 'icons-src/ifa.png', '--output', out], {
  cwd: desktop,
  stdio: 'inherit',
  // `pnpm` is `pnpm.cmd` on Windows.
  shell: process.platform === 'win32',
});
for (const name of readdirSync(out)) {
  if (!KEEP.has(name)) rmSync(join(out, name), { recursive: true, force: true });
}
