// Source unique de la plate-forme cible du sidecar Node et des addons natifs du cerveau :
// le triple hôte de rustc (`rustc -vV`). process.arch peut mentir (Node sous Rosetta).
import { execFileSync } from 'node:child_process';

/** Triple Rust → nommage de Node (process.platform / process.arch). */
const NODE_TARGETS = {
  'x86_64-apple-darwin': { platform: 'darwin', arch: 'x64' },
  'aarch64-apple-darwin': { platform: 'darwin', arch: 'arm64' },
  'x86_64-unknown-linux-gnu': { platform: 'linux', arch: 'x64' },
  'aarch64-unknown-linux-gnu': { platform: 'linux', arch: 'arm64' },
  'x86_64-pc-windows-msvc': { platform: 'win32', arch: 'x64' },
  'aarch64-pc-windows-msvc': { platform: 'win32', arch: 'arm64' },
};

export function hostTriple() {
  const triple = execFileSync('rustc', ['-vV'], { encoding: 'utf8' }).match(/^host: (\S+)$/m)?.[1];
  if (!triple) throw new Error('triple hôte introuvable (rustc -vV)');
  return triple;
}

/** { platform, arch } au sens de Node pour un triple Rust. */
export function nodeTarget(triple) {
  const target = NODE_TARGETS[triple];
  if (!target) throw new Error(`triple non pris en charge : ${triple}`);
  return target;
}
