import { execFileSync } from 'node:child_process';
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

// Step 12 modules handle dictated text, meeting transcripts, caller names, clipboards and file
// contents: none of it may reach a log, a panic message or a Debug dump. Logs carry counts,
// durations, model ids and error kinds only.
const REPO = fileURLToPath(new URL('../../../', import.meta.url));
// Must exist: a renamed or moved path fails the guard instead of silently leaving it unscanned.
const REQUIRED_PATHS = [
  'crates/ifa-dictation',
  'crates/ifa-meeting',
  'crates/ifa-voice/src',
  'apps/desktop/src-tauri/src/voice.rs',
  'apps/desktop/src-tauri/src/voice',
  'apps/desktop/src-tauri/src/voice_confirm.rs',
  'apps/desktop/src-tauri/src/banners.rs',
  'crates/ifa-screen/src/calls.rs',
  'crates/ifa-screen/src/macos/banners.rs',
  'crates/ifa-screen/src/windows/toasts.rs',
];
// Modules step 12 adds: scanned as `<m>.rs` and `<m>/**` as soon as either exists.
const MODULES = [
  ...['dictation', 'meeting', 'calls', 'drops', 'zone', 'band'].flatMap((m) => [
    `apps/desktop/src-tauri/src/${m}.rs`,
    `apps/desktop/src-tauri/src/${m}`,
  ]),
  ...['dictation', 'meetings', 'files', 'calls'].map((m) => `apps/brain/src/${m}`),
  'apps/desktop/src/meetings',
  ...['icons', 'updates', 'vitals'].flatMap((m) => [`apps/desktop/src-tauri/src/${m}.rs`, `apps/desktop/src-tauri/src/${m}`]),
  'crates/ifa-platform/src/vitals.rs',
  'crates/ifa-screen/src/banners.rs',
];

const OUTPUT_CALL = new RegExp(
  [
    String.raw`\b(?:(?:log|tracing)::)?(?:trace|debug|info|warn|error|log)!\s*\(`,
    String.raw`\b(?:e?print(?:ln)?|dbg|panic|unreachable|todo|unimplemented|assert(?:_eq|_ne)?)!\s*\(`,
    String.raw`\.(?:expect|expect_err)\s*\(`,
    String.raw`\b(?:console|logger|log)\.(?:trace|debug|info|warn|error|log)\s*\(`,
  ].join('|'),
  'g',
);
const SENSITIVE_NAMES = [
  'text', 'texts', 'transcript', 'transcripts', 'clip', 'clipboard', 'snippet', 'snippets',
  'utterance', 'words', 'content', 'contents', 'caller', 'body', 'snapshot', 'saved', 'rules',
  'cue', 'dictated', 'phrase', 'samples', 'payload', 'banner', 'path', 'paths', 'name', 'folder',
];
// A sensitive binding, unless only its length is used. A `.name` field or method is an error's,
// an enum's or a type's name, not a person's or a file's.
const SENSITIVE = new RegExp(
  String.raw`\b(?:${SENSITIVE_NAMES.map((n) => (n === 'name' ? String.raw`(?<!\.)name` : n)).join('|')})\b(?!\.len\(\)|\.length\b|\.is_empty\(\))`,
);

/** Arguments of the call opening just before `from`, up to its matching parenthesis. */
function callArgs(src: string, from: number): string {
  let depth = 1;
  for (let i = from; i < src.length; i++) {
    if (src[i] === '(') depth++;
    else if (src[i] === ')' && --depth === 0) return src.slice(from, i);
  }
  return src.slice(from);
}

/** String literals reduced to what they interpolate (`{text}`, `${text}`): plain wording is fine. */
function interpolations(args: string): string {
  return args.replace(/"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|`(?:[^`\\]|\\.)*`/g, (lit) =>
    [...lit.matchAll(/\$?\{([^{}]*)\}/g)].map((m) => ` ${m[1]} `).join(''),
  );
}

export function sensitiveLogCalls(src: string): string[] {
  return [...src.matchAll(OUTPUT_CALL)]
    .map((m) => interpolations(callArgs(src, m.index + m[0].length)))
    .filter((args) => SENSITIVE.test(args));
}

// Types holding owner text: their Debug must be hand-written (counts only), never derived.
const SENSITIVE_TYPES = ['TextRules', 'Snippet', 'Replacement', 'Snapshot'];
export function derivedDebugOfSensitiveTypes(src: string): string[] {
  const derive = new RegExp(
    String.raw`#\[derive\([^)]*\bDebug\b[^)]*\)\]\s*(?:#\[[^\]]*\]\s*)*pub\s+(?:struct|enum)\s+(${SENSITIVE_TYPES.join('|')})\b`,
    'g',
  );
  return [...src.matchAll(derive)].map((m) => m[1]);
}

/** Shipped sources only: test files and folders hold invented fixtures, not owner text. */
function sourceFiles(path: string): string[] {
  if (!existsSync(path)) return [];
  if (statSync(path).isFile()) return /\.(rs|ts|tsx)$/.test(path) && !/(^|\/)tests\.rs$|\.test\.tsx?$/.test(path) ? [path] : [];
  const skip = new Set(['target', 'node_modules', 'tests', 'test']);
  return readdirSync(path).flatMap((e) => (skip.has(e) ? [] : sourceFiles(join(path, e))));
}

// shortcut: everything after the first `#[cfg(test)]` is treated as test code (Rust test modules
// sit at the end of their file in this repo); move a mid-file test module to the end.
const shipped = (f: string) => readFileSync(f, 'utf8').split('#[cfg(test)]')[0];

describe('log guards', () => {
  const scanned = () => [...REQUIRED_PATHS, ...MODULES].flatMap((p) => sourceFiles(join(REPO, p)));

  it('required_paths_exist', () => {
    expect(REQUIRED_PATHS.filter((p) => !existsSync(join(REPO, p)))).toEqual([]);
  });

  it('no_sensitive_text_in_logs', () => {
    const files = scanned();
    expect(files.length).toBeGreaterThan(20);
    const hits = files.flatMap((f) =>
      sensitiveLogCalls(shipped(f)).map((args) => `${f.slice(REPO.length)}: ${args.trim()}`),
    );
    expect(hits).toEqual([]);
  });

  it('sensitive_types_have_no_derived_debug', () => {
    const hits = scanned().flatMap((f) => derivedDebugOfSensitiveTypes(shipped(f)).map((t) => `${f.slice(REPO.length)}: ${t}`));
    expect(hits).toEqual([]);
  });

  it('log_guard_catches_planted_fixture', () => {
    const planted = [
      'log::info!("dictated {}", text);',
      'eprintln!("heard {transcript}");',
      "log.warn('call from', { caller });",
      'console.debug(`got ${clipboard}`);',
      'warn!("x: {:?}", rules.words);',
      'dbg!(&utterance);',
      'print!("{snippet:?}");',
      'log::log!(Level::Info, "{}", body);',
      'panic!("bad {}", clip);',
      'x.expect(&format!("no {text}"));',
      'assert!(ok, "{}", transcript);',
    ].join('\n');
    expect(sensitiveLogCalls(planted)).toHaveLength(11);
    const clean = [
      'log::info!("dictated {} chars in {} ms", text.len(), ms);',
      "log.warn('paste failed', { kind });",
      'let re = Regex::new(p).expect("filler words are escaped");',
      'eprintln!("the text was not pasted: {kind}");',
    ].join('\n');
    expect(sensitiveLogCalls(clean)).toEqual([]);
    expect(derivedDebugOfSensitiveTypes('#[derive(Debug, Clone)]\n#[serde(default)]\npub struct TextRules {')).toEqual(['TextRules']);
    expect(derivedDebugOfSensitiveTypes('#[derive(Clone)]\npub struct Snippet {')).toEqual([]);
  });
});

// Every file that names Coucou or Handy code (ported, adapted, "after", "follows") has a row in
// docs/third-party-origins.md, and every row names files that exist.
describe('third-party origins', () => {
  // This guard, the NOTICE file (the attribution itself), and spike notes that only name an upstream
  // idea (the code they describe has its row).
  const NOT_PORTED = new Set(['apps/desktop/src/guards.test.ts', 'NOTICE', 'spikes/s2-paste/src/bin/paste_into.rs', 'spikes/s2-paste/src/lib.rs', 'spikes/s3-stt/src/main.rs']);

  it('origins_complete', () => {
    const doc = readFileSync(join(REPO, 'docs/third-party-origins.md'), 'utf8');
    const rows = new Set(
      doc
        .split('\n')
        .filter((l) => l.startsWith('| `'))
        .flatMap((l) => [...l.split('|')[1].matchAll(/`([\w.-]+(?:\/[\w.-]+)+)`/g)].map((m) => m[1])),
    );
    const tracked = execFileSync('git', ['ls-files'], { cwd: REPO, encoding: 'utf8' })
      .split('\n')
      .filter((f) => f && !/^docs\//.test(f) && !f.endsWith('.md') && existsSync(join(REPO, f)));
    const citing = tracked.filter((f) => /\b(Coucou|Handy)\b/.test(readFileSync(join(REPO, f), 'utf8')));
    expect(citing.length).toBeGreaterThan(20);
    expect(citing.filter((f) => !rows.has(f) && !NOT_PORTED.has(f))).toEqual([]);
    expect([...rows].filter((f) => !existsSync(join(REPO, f)))).toEqual([]);
  });
});
