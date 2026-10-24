import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

// Every source file of the desktop UI, as text (tests excluded).
const files = Object.entries(
  import.meta.glob<string>('./**/*.{ts,tsx,css}', { query: '?raw', import: 'default', eager: true }),
).filter(([path]) => !/\.test\.tsx?$/.test(path));

function offenders(pattern: RegExp, only: (path: string) => boolean = () => true): string[] {
  return files.filter(([path, src]) => only(path) && pattern.test(src)).map(([path]) => path);
}

describe('UI guards', () => {
  it('sees the sources', () => {
    expect(files.some(([p]) => p === './main.tsx')).toBe(true);
    expect(files.some(([p]) => p === './theme/tokens.css')).toBe(true);
  });

  it('no_html_sinks_in_desktop_src', () => {
    const sinks =
      /dangerouslySetInnerHTML|innerHTML|outerHTML|insertAdjacentHTML|\bhref\b|window\.open|<a[\s>]|plugin-shell/;
    expect(offenders(sinks)).toEqual([]);
  });

  it('colours_only_in_tokens', () => {
    // The always-dark graph and the orb's shader table keep their own palettes.
    const allowed = new Set(['./theme/tokens.css', './graph/theme.ts', './orb/look.ts']);
    expect(offenders(/#[0-9a-fA-F]{3,8}\b|\brgba?\(|\bhsla?\(/, (p) => !allowed.has(p))).toEqual([]);
  });

  it('no_backdrop_filter', () => {
    expect(offenders(/backdrop-filter|backdropFilter/)).toEqual([]);
  });

  it('no_set_interval', () => {
    expect(offenders(/\bsetInterval\s*\(/)).toEqual([]);
  });

  it('destructive_uses_house_button', () => {
    expect(offenders(/btn-danger/)).toEqual([]);
  });
});

// Step 12 modules handle dictated text, meeting transcripts, caller names and file contents:
// none of it may reach a log. Logs carry counts, durations, model ids and error kinds only.
const REPO = fileURLToPath(new URL('../../../', import.meta.url));
const SENSITIVE_PATHS = [
  'crates/ifa-dictation',
  'crates/ifa-meeting',
  'crates/ifa-voice/src/asr.rs',
  ...['dictation', 'meeting', 'calls', 'drops', 'zone'].map((m) => `apps/desktop/src-tauri/src/${m}.rs`),
  ...['dictation', 'meetings', 'files', 'calls'].map((m) => `apps/brain/src/${m}`),
];
const LOG_CALL =
  /\b(?:(?:log|tracing)::)?(?:trace|debug|info|warn|error)!\s*\(|\be?println!\s*\(|\b(?:console|logger|log)\.(?:trace|debug|info|warn|error|log)\s*\(/g;
// A sensitive binding, unless only its length is logged.
const SENSITIVE = /\b(?:text|transcript|caller|content|words|snippet)\b(?!\.len\(\)|\.length\b)/;

/** Arguments of the call opening just before `from`, up to its matching parenthesis. */
function callArgs(src: string, from: number): string {
  let depth = 1;
  for (let i = from; i < src.length; i++) {
    if (src[i] === '(') depth++;
    else if (src[i] === ')' && --depth === 0) return src.slice(from, i);
  }
  return src.slice(from);
}

export function sensitiveLogCalls(src: string): string[] {
  return [...src.matchAll(LOG_CALL)]
    .map((m) => callArgs(src, m.index + m[0].length))
    .filter((args) => SENSITIVE.test(args));
}

function sourceFiles(path: string): string[] {
  if (!existsSync(path)) return [];
  if (statSync(path).isFile()) return /\.(rs|ts|tsx)$/.test(path) ? [path] : [];
  return readdirSync(path).flatMap((e) => (e === 'target' || e === 'node_modules' ? [] : sourceFiles(join(path, e))));
}

describe('log guards', () => {
  it('no_sensitive_text_in_logs', () => {
    const hits = SENSITIVE_PATHS.flatMap((p) => sourceFiles(join(REPO, p))).flatMap((f) =>
      sensitiveLogCalls(readFileSync(f, 'utf8')).map((args) => `${f.slice(REPO.length)}: ${args.trim()}`),
    );
    expect(hits).toEqual([]);
  });

  it('log_guard_catches_planted_fixture', () => {
    const planted = [
      'log::info!("dictated {}", text);',
      'eprintln!("heard {transcript}");',
      "log.warn('call from', { caller });",
      'console.debug(snippet.body);',
      'warn!("x: {:?}", rules.words);',
    ].join('\n');
    expect(sensitiveLogCalls(planted)).toHaveLength(5);
    const clean = 'log::info!("dictated {} chars in {} ms", text.len(), ms);\nlog.warn(\'paste failed\', { kind });';
    expect(sensitiveLogCalls(clean)).toEqual([]);
  });
});
