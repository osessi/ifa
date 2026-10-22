// Regenerates the menu bar icons from their vector master, offline, with the Tauri CLI's own
// renderer: `node scripts/gen-tray-icons.mjs`. One 36 px PNG (18 pt at 2x, downsampled at 1x) per
// orb state: at rest without a dot, then the state's coloured dot (same colours as the orb).
import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync, mkdirSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const desktop = join(dirname(fileURLToPath(import.meta.url)), '..', 'apps', 'desktop');
const out = join(desktop, 'src-tauri', 'icons', 'tray');
const master = readFileSync(join(desktop, 'icons-src', 'tray.svg'), 'utf8');
const SIZE = 36;
const DOTS = { rest: null, listen: '#4aa3ff', speak: '#a477ff', think: '#ffb030', act: '#ff4a4a' };

mkdirSync(out, { recursive: true });
const work = mkdtempSync(join(tmpdir(), 'ifa-tray-'));
try {
  for (const [state, colour] of Object.entries(DOTS)) {
    // A dark ring keeps the dot apart from the orb on light and dark menu bars.
    const dot = colour ? `<circle cx="29" cy="28.5" r="5.6" fill="${colour}" stroke="#0e0c2e" stroke-width="1.6"/>` : '';
    const svg = join(work, `${state}.svg`);
    writeFileSync(svg, master.replace('<!--dot-->', dot));
    const dir = join(work, state);
    execFileSync('pnpm', ['exec', 'tauri', 'icon', svg, '--png', String(SIZE), '--output', dir], {
      cwd: desktop,
      stdio: 'inherit',
      shell: process.platform === 'win32',
    });
    copyFileSync(join(dir, `${SIZE}x${SIZE}.png`), join(out, `${state}.png`));
  }
} finally {
  rmSync(work, { recursive: true, force: true });
}
