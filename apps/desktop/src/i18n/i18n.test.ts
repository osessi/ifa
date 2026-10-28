import ts from 'typescript';
import { describe, expect, it } from 'vitest';
import tauriConf from '../../src-tauri/tauri.conf.json';
import fr from './fr.json';

// Every UI source file (tests excluded), parsed once.
const files = Object.entries(
  import.meta.glob<string>('../**/*.{ts,tsx}', { query: '?raw', import: 'default', eager: true }),
)
  .filter(([path]) => !/\.test\.tsx?$/.test(path) && !path.endsWith('.d.ts'))
  .map(([path, src]) => ({
    path,
    ast: ts.createSourceFile(path, src, ts.ScriptTarget.Latest, true, path.endsWith('.tsx') ? ts.ScriptKind.TSX : ts.ScriptKind.TS),
  }));

type Tree = { [k: string]: string | Tree };
const FR = fr as unknown as Tree;
const valueAt = (path: string): string | Tree | undefined =>
  path === '' ? FR : path.split('.').reduce<string | Tree | undefined>((o, k) => (o && typeof o === 'object' && (Array.isArray(o) ? /^\d+$/.test(k) && k in o : Object.hasOwn(o, k)) ? o[k] : undefined), FR);

function leaves(o: Tree, prefix = ''): [string, string][] {
  return Object.entries(o).flatMap(([k, v]): [string, string][] => {
    const p = prefix ? `${prefix}.${k}` : k;
    return typeof v === 'object' ? leaves(v, p) : [[p, v]];
  });
}
const ALL = leaves(FR);

// Keys read by the core (Rust), not by `src/`: enrollment texts, the calendar prompt (Info.plist), the menu bar.
// Window titles set in tauri.conf.json, by window label.
const WINDOW_TITLES: Record<string, string> = { settings: 'prefs.title', memory: 'memory.window', graph: 'graph.window', whatsnew: 'whatsNew.window', 'zone-overlay': 'zone.overlay.label', 'zone-editor': 'zone.editor.title', meetings: 'meetings.window' };
const CORE_KEYS = [...Object.values(WINDOW_TITLES), 'voice.enroll.phrases', 'voice.impostorPhrases', 'voice.windows.enroll', 'voice.reenrollReason', 'prefs.calendar.usageDescription', 'prefs.folders.usageDescription', 'zone.chip', ...['talk', 'today', 'graph', 'hideOrb', 'showOrb', 'settings', 'quit', 'meetingStart', 'meetingStop'].map((k) => `tray.${k}`)];

const unwrap = (e: ts.Expression): ts.Expression =>
  ts.isAsExpression(e) || ts.isParenthesizedExpression(e) || ts.isNonNullExpression(e) || ts.isSatisfiesExpression(e) ? unwrap(e.expression) : e;

// The declaration `name` refers to at `at`: the nearest enclosing scope that declares it.
function declarationOf(name: string, at: ts.Node): ts.Node | undefined {
  const binds = (b: ts.BindingName): boolean =>
    ts.isIdentifier(b) ? b.text === name : b.elements.some((e) => !ts.isOmittedExpression(e) && binds(e.name));
  const inList = (l: ts.VariableDeclarationList) => l.declarations.find((d) => binds(d.name));
  for (let n: ts.Node | undefined = at; n; n = n.parent) {
    if (ts.isSourceFile(n) || ts.isBlock(n) || ts.isModuleBlock(n) || ts.isCaseClause(n) || ts.isDefaultClause(n)) {
      for (const s of n.statements) {
        const d =
          (ts.isVariableStatement(s) && inList(s.declarationList)) ||
          ((ts.isFunctionDeclaration(s) || ts.isClassDeclaration(s)) && s.name?.text === name && s) ||
          (ts.isImportDeclaration(s) && s.importClause?.name?.text === name && s.importClause) ||
          (ts.isImportDeclaration(s) &&
            s.importClause?.namedBindings &&
            (ts.isNamespaceImport(s.importClause.namedBindings)
              ? s.importClause.namedBindings.name.text === name && s.importClause.namedBindings
              : s.importClause.namedBindings.elements.find((e) => e.name.text === name)));
        if (d) return d;
      }
    }
    if (ts.isFunctionLike(n)) {
      const p = n.parameters.find((q) => binds(q.name));
      if (p) return p;
    }
    if ((ts.isForStatement(n) || ts.isForOfStatement(n) || ts.isForInStatement(n)) && n.initializer && ts.isVariableDeclarationList(n.initializer)) {
      const d = inList(n.initializer);
      if (d) return d;
    }
    if (ts.isCatchClause(n) && n.variableDeclaration && binds(n.variableDeclaration.name)) return n.variableDeclaration;
  }
  return undefined;
}

const inType = (n: ts.Node): boolean => !!n.parent && (ts.isTypeNode(n.parent) || ts.isQualifiedName(n.parent) || inType(n.parent));

/**
 * What a file reads from fr.json: `fr.a.b`, aliases (`const t = fr.a; t.b`, aliases of aliases, resolved by
 * scope), and objects handed on whole (`fr.a[k]`, `t.list.map(…)`, `pick(t.ago, n)`).
 */
function readsOf(ast: ts.SourceFile) {
  const imp = ast.statements.find(
    (s): s is ts.ImportDeclaration => ts.isImportDeclaration(s) && /i18n\/fr\.json$/.test((s.moduleSpecifier as ts.StringLiteral).text),
  );
  const used = new Set<string>();
  const whole = new Set<string>();
  const fmtCalls: { paths: string[]; passed: Set<string> | null; at: string }[] = [];
  const root = imp?.importClause;
  if (!root?.name) return { used, whole, fmtCalls };

  // The fr.json object a declaration names, or null when it is anything else.
  const aliasMemo = new Map<ts.Node, string | null>([[root, '']]);
  const aliasPath = (decl: ts.Node | undefined): string | null => {
    if (!decl) return null;
    if (aliasMemo.has(decl)) return aliasMemo.get(decl)!;
    aliasMemo.set(decl, null);
    if (ts.isVariableDeclaration(decl) && ts.isIdentifier(decl.name) && decl.initializer) {
      const r = resolve(decl.initializer);
      if (r && typeof valueAt(r.path) === 'object') aliasMemo.set(decl, r.path);
    }
    return aliasMemo.get(decl)!;
  };
  // The key an expression reads, with the alias key it starts from.
  type Read = { base: string; path: string };
  function resolve(e: ts.Expression): Read | null {
    e = unwrap(e);
    if (ts.isIdentifier(e)) {
      const base = aliasPath(declarationOf(e.text, e));
      return base === null ? null : { base, path: base };
    }
    let from: Read | null = null;
    let seg = '';
    if (ts.isPropertyAccessExpression(e)) [from, seg] = [resolve(e.expression), e.name.text];
    else if (ts.isElementAccessExpression(e) && ts.isStringLiteralLike(e.argumentExpression))
      [from, seg] = [resolve(e.expression), e.argumentExpression.text];
    return from && { base: from.base, path: from.path ? `${from.path}.${seg}` : seg };
  }
  const isAliasInit = (n: ts.Node) => {
    let d: ts.Node = n;
    while (d.parent && (ts.isAsExpression(d.parent) || ts.isParenthesizedExpression(d.parent) || ts.isNonNullExpression(d.parent) || ts.isSatisfiesExpression(d.parent)))
      d = d.parent;
    return ts.isVariableDeclaration(d.parent) && d.parent.initializer === d && aliasPath(d.parent) !== null;
  };

  // The deepest existing key (`t.list.map` reads `list`); nothing when the first segment after the alias does not exist.
  const record = (n: ts.Expression) => {
    const r = resolve(n);
    if (!r || isAliasInit(n)) return;
    let q = r.path;
    while (q.length > r.base.length && valueAt(q) === undefined) q = q.slice(0, q.lastIndexOf('.'));
    if (q === r.base && r.path !== r.base) return;
    if (typeof valueAt(q) === 'string') used.add(q);
    else whole.add(q);
  };
  const isChainPart = (n: ts.Node) => {
    const p = n.parent;
    return (
      (ts.isPropertyAccessExpression(p) && p.expression === n) ||
      (ts.isElementAccessExpression(p) && p.expression === n && ts.isStringLiteralLike(p.argumentExpression))
    );
  };
  const visit = (n: ts.Node): void => {
    const p = n.parent;
    const isRead =
      ts.isPropertyAccessExpression(n) ||
      (ts.isElementAccessExpression(n) && ts.isStringLiteralLike(n.argumentExpression)) ||
      (ts.isIdentifier(n) &&
        !(ts.isPropertyAccessExpression(p) && p.name === n) &&
        !((ts.isVariableDeclaration(p) || ts.isPropertyAssignment(p) || ts.isParameter(p) || ts.isBindingElement(p)) && p.name === n) &&
        !ts.isImportClause(p) &&
        !inType(n));
    if (isRead && !isChainPart(n)) record(n as ts.Expression);
    if (ts.isCallExpression(n) && ts.isIdentifier(n.expression) && n.expression.text === 'fmt' && n.arguments.length > 0) {
      const target = unwrap(n.arguments[0]!);
      const r = resolve(target) ?? (ts.isElementAccessExpression(target) ? resolve(target.expression) : null);
      const vars = n.arguments[1] && unwrap(n.arguments[1]);
      const passed =
        vars && ts.isObjectLiteralExpression(vars) && !vars.properties.some(ts.isSpreadAssignment)
          ? new Set(vars.properties.map((pr) => (pr.name && (ts.isIdentifier(pr.name) || ts.isStringLiteral(pr.name)) ? pr.name.text : '?')))
          : null;
      const { line } = ast.getLineAndCharacterOfPosition(n.getStart());
      if (r) fmtCalls.push({ paths: [r.path], passed, at: `${ast.fileName}:${line + 1}` });
    }
    ts.forEachChild(n, visit);
  };
  visit(ast);
  return { used, whole, fmtCalls };
}

/**
 * Families read with a computed key (`fr.risk[card.risk]`, `t.ago.days`, `t.lines.map(…)`): every leaf counts as
 * read, or only the listed children when the family also holds keys read by name.
 */
const DYNAMIC: Record<string, '*' | string[]> = {
  'orb.label': '*',
  'zone.editor.tools': '*',
  'zone.editor.colors': '*',
  'band.status': '*',
  'band.notice': '*',
  'band.dictation': ['secure', 'noField', 'focusChanged', 'notTypable', 'noRead', 'accessibility', 'unreadable', 'failed', 'mic', 'micPermission', 'asr', 'asrModel', 'asrTimeout', 'crashed'],
  'settings.about.updates.failed': '*',
  providers: '*',
  risk: '*',
  'bubble.notice': '*',
  'voice.notHeard': '*',
  'bubble.undo': '*',
  'prefs.library.errors': '*',
  'prefs.roles': '*',
  'prefs.roles.fallback': '*',
  'prefs.roles.localState': '*',
  'prefs.preset': '*',
  'prefs.local.residency': '*',
  'prefs.local.profiles': '*',
  'prefs.daily.recap.notes': '*',
  'prefs.daily.calendar.status': '*',
  'prefs.daily.reminders.channels': '*',
  'prefs.notify.channels': '*',
  'prefs.sensitive.policies': '*',
  'prefs.sensitive.explain': '*',
  'prefs.screen.permissions': '*',
  'daily.snooze': '*',
  'daily.alert.type': '*',
  'daily.sources': '*',
  'daily.dnd.auto': '*',
  'daily.dnd.choices': ['off', 'hour', 'evening', 'tomorrow'],
  'orb.crown': ['talk', 'today', 'memory', 'settings'],
  'settings.general.statePick': '*',
  'settings.general.macAccents': '*',
  'settings.general.stateCaption': '*',
  'daily.categories': '*',
  'daily.unavailable': '*',
  'daily.panel.status': '*',
  'daily.panel.automations.weekdays': '*',
  'daily.panel.automations.state': '*',
  'daily.panel.automations.status': '*',
  'memory.kinds': '*',
  'memory.tabs': '*',
  'memory.sources': '*',
  'memory.periods': '*',
  'memory.confirm': ['episodes', 'facts', 'entities', 'summaries', 'activityDays'],
  'memory.settings.embeddingStates': '*',
  'memory.settings.embeddingModes': '*',
  'memory.settings.extractionModes': '*',
  'memory.settings.weekdays': '*',
  'memory.legba.filters': '*',
  'memory.legba.outcomes': '*',
  'memory.legba.actions': '*',
  'memory.legba.triggers': '*',
  'memory.legba.badges': '*',
  'graph.timeline.ago.days': '*',
  'graph.timeline.ago.weeks': '*',
  'graph.timeline.ago.months': '*',
  'graph.timeline.ago.years': '*',
  'graph.types': '*',
  'graph.sources': '*',
  'graph.summaryKinds': '*',
  'settings.nav.sections': '*',
  'settings.nav.groups': '*',
  'settings.general.themes': '*',
  'settings.general.accents': '*',
  'settings.general.eyeStyles': '*',
  'settings.general.rests': '*',
  'settings.voice.micStates': '*',
  'setup.privacy.lines': '*',
  'setup.welcome.lines': '*',
  'setup.models.presets': '*',
  'setup.permissions.names': '*',
  'setup.permissions.why': '*',
  'setup.wake': ['listening', 'heard', 'rejected', 'timeout'],
  'voice.disabled': '*',
  'bubble.confirm.send': ['to', 'cc', 'bcc', 'chat'],
  'daily.panel.automations.on.noticeKinds': '*',
  'daily.panel.automations.on.power': '*',
  'prefs.tasks.whatsapp': ['auto', 'desktop', 'web'],
  'prefs.tasks.recap': ['announce', 'off'],
  'prefs.tasks.banners': ['gmail', 'whatsapp'],
  'triggers.actions.builtin': '*',
  'triggers.taps.side': '*',
  'triggers.taps.sideShort': '*',
  'triggers.hotkeys.status': '*',
  'triggers.events.calendar': ['noSource', 'refused'],
  'triggers.events.folder.reason': '*',
  'modules.builtin.names': '*',
  'modules.kind': '*',
  'modules.status': '*',
  'modules.risk': '*',
  'modules.pinned': '*',
  'modules.network': ['none', 'hosts', 'any'],
  'modules.auth': ['none', 'header', 'oauth'],
  'modules.sourcePolicy': '*',
  'modules.warning': '*',
  'modules.error': '*',
  'modules.invalid': '*',
  'voice.settings.status': '*',
  'voice.enroll.errors': '*',
  'voice.enroll.wakeGuides': '*',
};

const reads = files.map(({ ast }) => readsOf(ast));
const used = new Set(reads.flatMap((r) => [...r.used]));
const wholeReads = new Set(reads.flatMap((r) => [...r.whole]));
const under = (key: string, family: string) => key === family || key.startsWith(`${family}.`);
const isRead = (key: string) =>
  used.has(key) ||
  CORE_KEYS.some((k) => under(key, k)) ||
  Object.entries(DYNAMIC).some(([family, only]) => (only === '*' ? under(key, family) : only.some((c) => under(key, `${family}.${c}`))));

// Visible names that are not translated: the brand and the Bô (Fa's protective rites).
const ALLOWED_TEXT = new Set(['Ifa', 'Bô']);
// Attributes VoiceOver reads or the owner sees, and the house components' text props.
const TEXT_ATTRS = new Set(['aria-label', 'aria-description', 'aria-valuetext', 'title', 'placeholder', 'alt', 'label', 'hint', 'footer', 'body', 'confirmLabel', 'error']);

function hardCoded(ast: ts.SourceFile): string[] {
  const found: string[] = [];
  const at = (n: ts.Node) => `${ast.fileName}:${ast.getLineAndCharacterOfPosition(n.getStart()).line + 1}`;
  const hasWord = (s: string) => /\p{L}/u.test(s) && !ALLOWED_TEXT.has(s.trim());
  const visit = (n: ts.Node): void => {
    if (ts.isJsxText(n) && hasWord(n.text)) found.push(`${at(n)} text « ${n.text.trim()} »`);
    if (ts.isJsxAttribute(n) && TEXT_ATTRS.has(n.name.getText(ast)) && n.initializer) {
      const init = n.initializer;
      const lit = ts.isStringLiteral(init) ? init : ts.isJsxExpression(init) && init.expression ? unwrap(init.expression) : null;
      if (lit && (ts.isStringLiteral(lit) || ts.isNoSubstitutionTemplateLiteral(lit)) && hasWord(lit.text))
        found.push(`${at(n)} ${n.name.getText(ast)}="${lit.text}"`);
    }
    ts.forEachChild(n, visit);
  };
  visit(ast);
  return found;
}

describe('i18n', () => {
  it('sees the sources and the strings', () => {
    expect(files.some((f) => f.path === '../main.tsx')).toBe(true);
    expect(ALL.length).toBeGreaterThan(500);
    // The reader resolves aliases: `const t = fr.setup.welcome; t.title`.
    expect(used.has('setup.welcome.title')).toBe(true);
  });

  it('dynamic_families_are_listed', () => {
    // A new computed read is listed above on purpose; a listed family nobody reads any more is dropped.
    expect([...wholeReads].filter((w) => !(w in DYNAMIC)).sort()).toEqual([]);
    expect(Object.keys(DYNAMIC).filter((w) => !wholeReads.has(w))).toEqual([]);
  });

  it('no_unused_keys', () => {
    expect(ALL.map(([k]) => k).filter((k) => !isRead(k))).toEqual([]);
  });

  it('no_hard_coded_strings', () => {
    // Dev-only benches and the gallery are never in a production build and speak to the developer.
    const shipped = files.filter((f) => !/^\.\.\/(graph\/bench|dev)\//.test(f.path));
    expect(shipped.flatMap(({ ast }) => hardCoded(ast))).toEqual([]);
  });

  it('window_titles_come_from_fr_json', () => {
    const titles = Object.fromEntries(tauriConf.app.windows.map((w) => [w.label, w.title]));
    for (const [label, key] of Object.entries(WINDOW_TITLES)) expect(titles[label], label).toBe(valueAt(key));
    for (const t of Object.values(titles)) expect(t).not.toContain("'");
  });

  it('placeholders_match', () => {
    const calls = reads.flatMap((r) => r.fmtCalls);
    expect(calls.length).toBeGreaterThan(30);
    const missing: string[] = [];
    for (const { paths, passed, at } of calls) {
      if (!passed) continue;
      for (const p of paths) {
        const v = valueAt(p);
        const strings = typeof v === 'string' ? [[p, v] as [string, string]] : v ? leaves(v, p) : [];
        for (const [key, s] of strings)
          for (const [, name] of s.matchAll(/\{(\w+)\}/g)) if (!passed.has(name!)) missing.push(`${at} ${key} {${name}}`);
      }
    }
    expect(missing).toEqual([]);
  });

  it('french_typography', () => {
    const bad: string[] = [];
    for (const [k, s] of ALL) {
      if (s.includes("'")) bad.push(`${k}: straight apostrophe`);
      if (s.includes('...')) bad.push(`${k}: ... instead of …`);
      // A narrow no-break space before ? ! ; : (a colon of a URL, a port or a time is not punctuation).
      if (/(^|[^ ])[?!;](?=\s|$|[»)])|[^ ]:(?=\s|$)/.test(s) && !/^[?!;:]$/.test(s)) bad.push(`${k}: no U+202F before ? ! ; : in « ${s} »`);
      if (/«(?! )|(?<! )»/.test(s)) bad.push(`${k}: no U+202F inside « » in « ${s} »`);
    }
    expect(bad).toEqual([]);
  });

  it('register_is_consistent', () => {
    // Owner decision 9: « vous » everywhere. « d’un ton naturel » is the noun.
    const tu = /(?<!\p{L})(tu|ta|ton|tes|toi)(?!\p{L})/iu;
    expect(ALL.filter(([, s]) => tu.test(s.replace(/d’un ton\b/g, ''))).map(([k, s]) => `${k}: ${s}`)).toEqual([]);
  });

  it('no_participants_warning', () => {
    // Owner decision: Ifa never asks the owner to warn or inform the other people in a meeting.
    const meeting = ALL.filter(([k, s]) => /meeting/i.test(k) || /réunion/i.test(s));
    expect(meeting.length).toBeGreaterThan(40);
    const warn = /préven|avertiss|inform|consent|particip/i;
    expect(meeting.filter(([, s]) => warn.test(s)).map(([k, s]) => `${k}: ${s}`)).toEqual([]);
  });
});
