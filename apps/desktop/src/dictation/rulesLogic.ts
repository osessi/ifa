// The owner's dictation settings (`dictation.config`, read by the core's `DictationConfig`):
// parsed leniently (anything unreadable is the default), validated before it is saved.

export const CONFIG_KEY = 'dictation.config';
export const MODEL_KEY = 'transcription.dictation';

export const KEYS = ['right_command', 'right_option', 'right_ctrl', 'fn'] as const;
export type DictKey = (typeof KEYS)[number];
export const STYLES = ['verbatim', 'natural', 'polished'] as const;
export type Style = (typeof STYLES)[number];
export const MODES = ['polish', 'prompt', 'translate'] as const;
export type Mode = (typeof MODES)[number];
export const SPOKEN = ['fr', 'en', 'auto'] as const;
export type Spoken = (typeof SPOKEN)[number];

/** Languages offered for translation (codes; names come from `Intl.DisplayNames`). */
export const TARGET_LANGS = [
  'af', 'am', 'ar', 'az', 'be', 'bg', 'bn', 'bs', 'ca', 'cs', 'cy', 'da', 'de', 'el', 'en', 'es', 'et', 'eu', 'fa', 'fi', 'fil', 'fr', 'ga',
  'gl', 'gu', 'ha', 'he', 'hi', 'hr', 'hu', 'hy', 'id', 'ig', 'is', 'it', 'ja', 'ka', 'kk', 'km', 'kn', 'ko', 'lo', 'lt', 'lv', 'mg', 'mk',
  'ml', 'mn', 'mr', 'ms', 'mt', 'my', 'ne', 'nl', 'no', 'pa', 'pl', 'ps', 'pt', 'pt-BR', 'ro', 'ru', 'rw', 'si', 'sk', 'sl', 'so', 'sq',
  'sr', 'sv', 'sw', 'ta', 'te', 'th', 'tr', 'uk', 'ur', 'uz', 'vi', 'wo', 'yo', 'zh', 'zu',
] as const;

export const LIMITS = { words: 500, word: 40, rows: 200, from: 60, to: 200, cue: 60, body: 4000, app: 128 } as const;

export interface Replacement {
  from: string;
  to: string;
}
export interface Snippet {
  cue: string;
  body: string;
}
export interface AppStyle {
  app: string;
  style: Style;
}
export interface Rules {
  words: string[];
  replacements: Replacement[];
  snippets: Snippet[];
  removeFillers: boolean;
  appStyles: AppStyle[];
  defaultStyle: Style;
}
export interface DictationConfig {
  enabled: boolean;
  key: DictKey;
  lang: Spoken;
  rules: Rules;
  polish: boolean;
  mode: Mode;
  targetLang: string;
}

/** Right ⌘ on a Mac, right Ctrl elsewhere (as the core's `DictKey::default_for_os`). */
export const defaultKey = (isMac: boolean): DictKey => (isMac ? 'right_command' : 'right_ctrl');
export const isMac = () => typeof navigator !== 'undefined' && /Mac/.test(navigator.platform || navigator.userAgent);

export function defaultConfig(mac = isMac()): DictationConfig {
  return {
    enabled: true,
    key: defaultKey(mac),
    lang: 'fr',
    rules: { words: [], replacements: [], snippets: [], removeFillers: true, appStyles: [], defaultStyle: 'natural' },
    polish: false,
    mode: 'polish',
    targetLang: 'en',
  };
}

const rec = (v: unknown): Record<string, unknown> => (v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : {});
const oneOf = <T extends string>(list: readonly T[], v: unknown, d: T): T => (list.includes(v as T) ? (v as T) : d);
const strings = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []);
const pairs = <K extends string>(v: unknown, a: K, b: K): Record<K, string>[] =>
  (Array.isArray(v) ? v : []).flatMap((x) => {
    const r = rec(x);
    return typeof r[a] === 'string' && typeof r[b] === 'string' ? [{ [a]: r[a], [b]: r[b] } as Record<K, string>] : [];
  });

/** The stored value, every field checked; what is missing or wrong takes its default. */
export function parseConfig(raw: unknown, mac = isMac()): DictationConfig {
  const d = defaultConfig(mac);
  const r = rec(raw);
  const rules = rec(r.rules);
  return {
    enabled: typeof r.enabled === 'boolean' ? r.enabled : d.enabled,
    key: oneOf(KEYS, r.key, d.key),
    lang: oneOf(SPOKEN, r.lang, d.lang),
    polish: r.polish === true,
    mode: oneOf(MODES, r.mode, d.mode),
    targetLang: oneOf(TARGET_LANGS, r.targetLang, d.targetLang as (typeof TARGET_LANGS)[number]),
    rules: {
      words: strings(rules.words),
      replacements: pairs(rules.replacements, 'from', 'to'),
      snippets: pairs(rules.snippets, 'cue', 'body'),
      removeFillers: typeof rules.removeFillers === 'boolean' ? rules.removeFillers : d.rules.removeFillers,
      appStyles: (Array.isArray(rules.appStyles) ? rules.appStyles : []).flatMap((x) => {
        const a = rec(x);
        return typeof a.app === 'string' && STYLES.includes(a.style as Style) ? [{ app: a.app, style: a.style as Style }] : [];
      }),
      defaultStyle: oneOf(STYLES, rules.defaultStyle, d.rules.defaultStyle),
    },
  };
}

/** Why a new entry is refused (the page words it), or `null`. */
export type RuleError = 'empty' | 'tooLong' | 'duplicate' | 'tooMany' | 'appId';

const fold = (s: string) => s.trim().toLocaleLowerCase('fr');
const tooLong = (s: string, max: number) => Array.from(s).length > max;

export function checkWord(word: string, words: readonly string[]): RuleError | null {
  const w = word.trim();
  if (!w) return 'empty';
  if (tooLong(w, LIMITS.word)) return 'tooLong';
  if (words.length >= LIMITS.words) return 'tooMany';
  return words.some((x) => fold(x) === fold(w)) ? 'duplicate' : null;
}

export function checkReplacement(r: Replacement, list: readonly Replacement[]): RuleError | null {
  if (!r.from.trim() || !r.to.trim()) return 'empty';
  if (tooLong(r.from, LIMITS.from) || tooLong(r.to, LIMITS.to)) return 'tooLong';
  if (list.length >= LIMITS.rows) return 'tooMany';
  return list.some((x) => fold(x.from) === fold(r.from)) ? 'duplicate' : null;
}

export function checkSnippet(s: Snippet, list: readonly Snippet[]): RuleError | null {
  if (!s.cue.trim() || !s.body.trim()) return 'empty';
  if (tooLong(s.cue, LIMITS.cue) || tooLong(s.body, LIMITS.body)) return 'tooLong';
  if (list.length >= LIMITS.rows) return 'tooMany';
  return list.some((x) => fold(x.cue) === fold(s.cue)) ? 'duplicate' : null;
}

/** A bundle id (`com.apple.mail`) or an exe name (`outlook.exe`). */
const APP_RE = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;

export function checkApp(app: string, list: readonly AppStyle[]): RuleError | null {
  const a = app.trim();
  if (!a) return 'empty';
  if (tooLong(a, LIMITS.app)) return 'tooLong';
  if (!APP_RE.test(a)) return 'appId';
  if (list.length >= LIMITS.rows) return 'tooMany';
  return list.some((x) => x.app.toLowerCase() === a.toLowerCase()) ? 'duplicate' : null;
}

/** The dictation key of a `keydown` (`MetaRight` → right ⌘); `null` for any other key (Fn sends none). */
export function keyFromCode(code: string): DictKey | null {
  return code === 'MetaRight' ? 'right_command' : code === 'AltRight' ? 'right_option' : code === 'ControlRight' ? 'right_ctrl' : null;
}

/** French name of a language code (« anglais » → « Anglais »). */
export function languageName(code: string): string {
  try {
    const name = new Intl.DisplayNames(['fr'], { type: 'language' }).of(code) ?? code;
    return name.charAt(0).toLocaleUpperCase('fr') + name.slice(1);
  } catch {
    return code;
  }
}

/** The numbers of « Statistiques » (`dictation_stats`). */
export interface StatsSummary {
  words: number;
  dictations: number;
  wordsPerMinute: number;
  minutesSaved: number;
  streak: number;
  todayWords: number;
  topApps: [string, number][];
}

const num = (v: unknown) => (typeof v === 'number' && Number.isFinite(v) && v >= 0 ? v : 0);

/** The core's answer, numbers checked; app ids stay untrusted text. */
export function parseStats(raw: unknown): StatsSummary | null {
  const r = rec(raw);
  if (!('words' in r)) return null;
  return {
    words: num(r.words),
    dictations: num(r.dictations),
    wordsPerMinute: num(r.wordsPerMinute),
    minutesSaved: num(r.minutesSaved),
    streak: num(r.streak),
    todayWords: num(r.todayWords),
    topApps: (Array.isArray(r.topApps) ? r.topApps : [])
      .filter((x): x is [string, number] => Array.isArray(x) && typeof x[0] === 'string' && typeof x[1] === 'number')
      .slice(0, 5),
  };
}
