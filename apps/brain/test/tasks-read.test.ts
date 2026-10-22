import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AxNode } from '@ifa/protocol';
import type { Db } from '../src/db/open.js';
import { ScreenSessionState, screenDecision } from '../src/legba/screen.js';
import { catalogApp } from '../src/tasks/catalog.js';
import { READ_ITEMS_MAX, itemsFromRows, readList, type ReadDeps, type ReadRequest } from '../src/tasks/read.js';
import type { Row } from '../src/tasks/rows.js';
import type { FakeScreen, FakeScreenOptions } from './fakes/fakeScreenCore.js';
import { screenHarness, type ScreenHarness } from './fakes/screenHarness.js';
import { useTempDir } from './helpers.js';

// Expectations below use the macOS app ids and words (picked when the modules load).
vi.hoisted(() => {
  process.env.IFA_TEST_OS ??= 'macos';
});

const tmp = useTempDir();
const dbs: Db[] = [];
afterEach(() => {
  for (const db of dbs.splice(0)) db.close();
});

const TZ = 'Africa/Porto-Novo';
// Wednesday 21 October 2026, 14:30 in Cotonou.
const NOW = new Date('2026-10-21T13:30:00Z');
const GMAIL = catalogApp('gmail')!;
const WHATSAPP = catalogApp('whatsapp')!;

type Mail = [from: string, subject: string, snippet: string, time: string];
let ids = 100;
/** A Gmail-like inbox page: one AXRow per mail, sender / subject / snippet / time texts inside. */
function inbox(mails: Mail[]): FakeScreen {
  const nodes: Partial<AxNode>[] = [{ id: ids++, role: 'AXTextField', label: 'Rechercher dans les messages', frame: { x: 200, y: 10, w: 600, h: 30 } }];
  mails.forEach(([from, subject, snippet, time], i) => {
    const y = 100 + i * 40;
    nodes.push({ id: ids++, role: 'AXRow', label: '', frame: { x: 0, y, w: 1200, h: 40 } });
    for (const [x, label] of [
      [100, from],
      [300, subject],
      [500, snippet],
      [1100, time],
    ] as const) {
      nodes.push({ id: ids++, role: 'AXStaticText', label, pressable: false, frame: { x, y: y + 12, w: 150, h: 16 } });
    }
  });
  return { url: 'https://mail.google.com/mail/u/0/#inbox', title: 'Boîte de réception - Gmail', nodes };
}
const rowIds = (s: FakeScreen) => s.nodes.filter((n) => n.role === 'AXRow').map((n) => n.id!);

const PAGE1 = inbox([
  ['Koffi', 'Facture', 'Voici la facture', '10:42'],
  ['Awa', 'Dîner', 'On se voit ce soir ?', '09:15'],
  ['Zinsou', 'Photos', 'Les photos du week-end', '08:01'],
]);
const PAGE2 = inbox([
  ['Zinsou', 'Photos', 'Les photos du week-end', '08:01'],
  ['Awa', 'Réunion', 'Compte rendu', 'Hier'],
  ['Koffi', 'Ancien', 'Message ancien', 'lundi'],
]);
const PAGE3 = inbox([['Awa', 'Très ancien', 'Rien', '1 oct.']]);
const DESKTOP: FakeScreen = { app: { bundleId: 'com.apple.finder', name: 'Finder' }, nodes: [{ label: 'Bureau', role: 'AXGroup' }] };

/** Desktop, then the inbox once opened, then the next page on each scroll. */
function inboxScreens(pages: FakeScreen[], over: Partial<FakeScreenOptions> = {}): FakeScreenOptions {
  const screens: Record<string, FakeScreen> = { desktop: DESKTOP };
  pages.forEach((p, i) => (screens[`p${i + 1}`] = p));
  return {
    screens,
    start: 'desktop',
    next: (s, a) => {
      if (a.kind === 'open_url' || a.kind === 'open_app') return 'p1';
      if (a.kind !== 'scroll') return undefined;
      const i = Number(s.slice(1));
      return i < pages.length ? `p${i + 1}` : s;
    },
    ...over,
  };
}

function setup(screen: FakeScreenOptions): { h: ScreenHarness; deps: ReadDeps } {
  const h = screenHarness(tmp(), [], screen);
  dbs.push(h.db);
  return { h, deps: { ...h.deps, now: () => NOW, timeZone: () => TZ } };
}
const request = (over: Partial<ReadRequest> = {}): ReadRequest => ({
  app: GMAIL,
  since: Date.parse('2026-10-20T00:00:00Z'),
  pages: 5,
  trigger: 'schedule',
  announceFr: 'Je lis Gmail… — bougez la souris pour arrêter',
  signal: new AbortController().signal,
  ...over,
});
const calls = (h: ScreenHarness, method: string) => h.core.calls.filter((c) => c.method === method);

describe('readList', () => {
  it('reader_makes_no_model_call', async () => {
    const { h, deps } = setup(inboxScreens([PAGE1]));
    const res = await readList(request({ pages: 1 }), deps);
    expect(res).toMatchObject({ status: 'ok', partial: false });
    if (res.status !== 'ok') return;
    expect(res.items.map((i) => [i.from, i.subject, i.text])).toEqual([
      ['Koffi', 'Facture', 'Voici la facture'],
      ['Awa', 'Dîner', 'On se voit ce soir ?'],
      ['Zinsou', 'Photos', 'Les photos du week-end'],
    ]);
    expect(res.items[0]).toMatchObject({ sourceId: 'gmail', kind: 'email', at: Date.parse('2026-10-21T09:42:00Z'), trusted: false });
    expect(h.model.requests).toHaveLength(0);
    expect(calls(h, 'screen.observe').every((c) => c.params.image === false && c.params.ax === true)).toBe(true);
    expect(calls(h, 'screen.open_url')[0]!.params).toEqual({ sessionId: 'sess-1', url: 'https://mail.google.com/mail/u/0/#inbox' });
    expect(calls(h, 'screen.session.start')[0]!.params).toMatchObject({ restoreFront: true });
    // A normal finish brings the owner's app back.
    expect(calls(h, 'screen.session.end')[0]!.params).toEqual({ sessionId: 'sess-1', restoreFront: true });
    expect(h.events.find((e) => e.kind === 'screen' && e.state === 'started')).toMatchObject({ summary: 'Je lis Gmail… — bougez la souris pour arrêter' });
    expect(h.events.filter((e) => e.kind === 'confirm')).toEqual([]);
  });

  it('reader_scrolls_until_since', async () => {
    const { h, deps } = setup(inboxScreens([PAGE1, PAGE2, PAGE3]));
    // Since yesterday noon: « Hier » is kept (day precision), « lundi » is older and stops the scroll.
    const res = await readList(request({ since: Date.parse('2026-10-20T11:00:00Z') }), deps);
    expect(res.status).toBe('ok');
    if (res.status !== 'ok') return;
    expect(res.items.map((i) => i.subject)).toEqual(['Facture', 'Dîner', 'Photos', 'Réunion']);
    const scrolls = calls(h, 'screen.act');
    expect(scrolls).toHaveLength(1);
    expect(scrolls[0]!.params.action).toEqual({ kind: 'scroll', target: { kind: 'element', id: rowIds(PAGE1)[1] }, dx: 0, dy: 10 });
    expect(scrolls[0]!.params.declaredRisk).toBe('navigate');
    expect(calls(h, 'screen.classify')).toHaveLength(1);
  });

  it('reader_stops_on_no_new_rows', async () => {
    const { h, deps } = setup(inboxScreens([PAGE1]));
    const res = await readList(request({ since: 0 }), deps);
    expect(res).toMatchObject({ status: 'ok', partial: false });
    if (res.status !== 'ok') return;
    expect(res.items).toHaveLength(3);
    expect(calls(h, 'screen.act')).toHaveLength(1);
  });

  it('reader_waits_for_the_list_then_gives_up', async () => {
    // The inbox page loads empty, then shows its rows at the third look.
    const loading: FakeScreen = { ...inbox([]), nodes: [] };
    const clock = (step: number) => {
      let t = NOW.getTime();
      return () => new Date((t += step));
    };
    const loads = inboxScreens([PAGE1], { observed: (n, s) => (s === 'p1' && n < 3 ? 'loading' : s === 'loading' && n >= 3 ? 'p1' : undefined) });
    loads.screens.loading = loading;
    const late = setup(loads);
    const res = await readList(request({ pages: 1, since: 0 }), { ...late.deps, now: clock(1_000) });
    expect(res).toMatchObject({ status: 'ok' });
    expect(calls(late.h, 'screen.observe')).toHaveLength(3);
    // Never loaded: given up once the injected clock passes the load deadline.
    const never = inboxScreens([PAGE1], { observed: () => 'loading' });
    never.screens.loading = loading;
    const stuck = setup(never);
    const gaveUp = await readList(request({ pages: 1, since: 0 }), { ...stuck.deps, now: clock(4_000) });
    expect(gaveUp).toMatchObject({ status: 'unavailable', reason: 'error' });
    expect(calls(stuck.h, 'screen.observe').length).toBeLessThanOrEqual(4);
  });

  it('reader_login_page_unavailable', async () => {
    const login: FakeScreen = {
      url: 'https://accounts.google.com/v3/signin/identifier',
      title: 'Gmail',
      nodes: [
        { id: 1, role: 'AXTextField', label: 'Adresse e-mail ou téléphone' },
        { id: 2, role: 'AXTextField', label: 'Mot de passe', secure: true },
      ],
    };
    const { h, deps } = setup(inboxScreens([login]));
    const res = await readList(request(), deps);
    expect(res).toEqual({ status: 'unavailable', reason: 'not_signed_in' });
    expect(calls(h, 'screen.act')).toEqual([]);
    expect(calls(h, 'screen.fill_credential')).toEqual([]);
    expect(h.events.filter((e) => e.kind === 'confirm')).toEqual([]);
  });

  it('reader_detects_signed_out_en', async () => {
    const qr: FakeScreen = {
      app: { bundleId: 'net.whatsapp.WhatsApp', name: 'WhatsApp' },
      title: 'WhatsApp',
      source: 'whatsapp',
      localOnly: true,
      nodes: [
        { id: 1, role: 'AXStaticText', label: 'Use WhatsApp on your computer', pressable: false },
        { id: 2, role: 'AXImage', label: 'Scan the QR code', pressable: false },
        { id: 3, role: 'AXButton', label: 'Link with phone number' },
      ],
    };
    const { h, deps } = setup(inboxScreens([qr]));
    const res = await readList(request({ app: WHATSAPP }), deps);
    expect(res).toEqual({ status: 'unavailable', reason: 'not_signed_in' });
    expect(calls(h, 'system.open')).toHaveLength(1);
    expect(calls(h, 'screen.act')).toEqual([]);
  });

  it('reader_interrupted_returns_partial_and_restores', async () => {
    let h!: ScreenHarness;
    const s = setup(inboxScreens([PAGE1, PAGE2], { onAct: () => h.interrupts.notify('sess-1') }));
    h = s.h;
    const res = await readList(request({ since: 0 }), s.deps);
    expect(res).toMatchObject({ status: 'ok', partial: true });
    if (res.status !== 'ok') return;
    expect(res.items.map((i) => i.subject)).toEqual(['Facture', 'Dîner', 'Photos']);
    // The front app is recorded at the start; the core brings it back only after a normal end,
    // so an interrupted read never asks for it (the owner took the screen back).
    expect(calls(h, 'screen.session.start')[0]!.params).toMatchObject({ restoreFront: true });
    expect(calls(h, 'screen.session.end')[0]!.params).toEqual({ sessionId: 'sess-1' });
    expect(calls(h, 'screen.observe')).toHaveLength(1);
  });

  it('read_only_refuses_without_asking', async () => {
    const page = { ...PAGE1, risk: Object.fromEntries(rowIds(PAGE1).map((id) => [id, 'consequential' as const])) };
    const { h, deps } = setup(inboxScreens([page]));
    const res = await readList(request({ since: 0, trigger: 'text' }), deps);
    // The rows already read are kept; the refused scroll ends the read without a card.
    expect(res).toMatchObject({ status: 'ok', partial: true });
    expect(h.events.filter((e) => e.kind === 'confirm')).toEqual([]);
    expect(calls(h, 'screen.act')).toEqual([]);
    const audit = h.db.raw.prepare("SELECT payload_json FROM audit_log WHERE action = 'legba.screen_read_only_refused'").all() as { payload_json: string }[];
    expect(audit).toHaveLength(1);
    expect(JSON.parse(audit[0]!.payload_json)).toMatchObject({ action: 'scroll', risk: 'consequential' });
  });

  it('refused_source_is_refused_before_capture', async () => {
    const { h, deps } = setup(inboxScreens([PAGE1]));
    const res = await readList(request(), { ...deps, policyOf: (s) => (s === 'gmail' ? 'refuse' : 'online') });
    expect(res).toEqual({ status: 'unavailable', reason: 'refused' });
    expect(calls(h, 'screen.observe')).toEqual([]);
  });

  it('items_untrusted_and_bounded', async () => {
    const first = setup(inboxScreens([PAGE1]));
    const second = setup(inboxScreens([PAGE1]));
    const a = await readList(request({ pages: 1 }), first.deps);
    const b = await readList(request({ pages: 1 }), second.deps);
    if (a.status !== 'ok' || b.status !== 'ok') throw new Error('read failed');
    expect(a.items.map((i) => i.externalId)).toEqual(b.items.map((i) => i.externalId));
    expect(new Set(a.items.map((i) => i.externalId)).size).toBe(3);
    expect(a.items.every((i) => /^[0-9a-f]{32}$/.test(i.externalId) && i.trusted === false)).toBe(true);

    const frame = { x: 0, y: 0, w: 10, h: 10 };
    const rows: Row[] = Array.from({ length: 150 }, (_, i) => ({
      id: i,
      frame,
      texts: [`Awa ${i}`, 'Objet', ...Array.from({ length: 10 }, () => 'x'.repeat(200)), 'Hier'],
    }));
    const items = itemsFromRows(GMAIL, rows, NOW, TZ, 0);
    expect(items).toHaveLength(READ_ITEMS_MAX);
    expect(items.every((i) => Array.from(i.text).length <= 2000 && i.trusted === false)).toBe(true);
    // No time on the row: read now, kept.
    const [noTime] = itemsFromRows(WHATSAPP, [{ id: 1, frame, texts: ['Koffi', 'Salut', 'Ça va ?'] }], NOW, TZ, NOW.getTime());
    expect(noTime).toMatchObject({ at: NOW.getTime(), from: 'Koffi', subject: null, text: 'Salut — Ça va ?', kind: 'message' });
    // Unread markers are not a sender.
    const [unread] = itemsFromRows(GMAIL, [{ id: 1, frame, texts: ['Non lu', 'Koffi', 'Objet', 'Texte', '10:42'] }], NOW, TZ, 0);
    expect(unread).toMatchObject({ from: 'Koffi', subject: 'Objet', text: 'Texte' });
  });
});

describe('read-only sessions', () => {
  it('read_only_table', () => {
    for (const trigger of ['text', 'schedule', 'event'] as const) {
      const ctx = { trigger, firstAction: true, readOnly: true };
      expect(screenDecision('navigate', ctx)).toBe('allow');
      expect(screenDecision('input', ctx)).toBe('refuse');
      expect(screenDecision('consequential', ctx)).toBe('refuse');
      expect(screenDecision('financial', ctx)).toBe('refuse');
    }
    expect(new ScreenSessionState('schedule', { readOnly: true }).readOnly).toBe(true);
    expect(new ScreenSessionState('schedule').readOnly).toBe(false);
    expect(screenDecision('navigate', { trigger: 'schedule', firstAction: true })).toBe('confirm');
  });
});

describe('reader review fixes', () => {
  /** Like Chrome and WhatsApp: each row's own AX label is its text (sender, subject, preview). */
  const labelled = (s: FakeScreen): FakeScreen => {
    const texts = s.nodes.filter((n) => n.role === 'AXStaticText');
    return {
      ...s,
      nodes: s.nodes.map((n) => {
        if (n.role !== 'AXRow') return n;
        const inside = texts.filter((t) => t.frame!.y >= n.frame!.y && t.frame!.y < n.frame!.y + n.frame!.h);
        return { ...n, label: inside.map((t) => t.label).join(', ') };
      }),
    };
  };
  const auditText = (h: ScreenHarness) => (h.db.raw.prepare('SELECT action, payload_json FROM audit_log').all() as { action: string; payload_json: string }[]).map((r) => r.action + r.payload_json).join('\n');
  const ROW_WORDS = ['Koffi', 'Facture', 'Voici la facture', 'Awa', 'Dîner', 'On se voit', 'Zinsou', 'Photos'];

  it('read_audit_has_no_row_text', async () => {
    const { h, deps } = setup(inboxScreens([labelled(PAGE1), labelled(PAGE2)]));
    const res = await readList(request({ since: 0, pages: 2 }), deps);
    expect(res.status).toBe('ok');
    expect(calls(h, 'screen.act')).toHaveLength(1);
    const audit = auditText(h);
    expect(audit).toContain('scroll');
    for (const w of ROW_WORDS) expect(audit).not.toContain(w);
  });

  it('refused_read_audit_has_no_row_text', async () => {
    const page = labelled(PAGE1);
    const risky = { ...page, risk: Object.fromEntries(page.nodes.map((n) => [n.id!, 'consequential' as const])) };
    const { h, deps } = setup(inboxScreens([risky]));
    const res = await readList(request({ since: 0, trigger: 'text' }), deps);
    expect(res).toMatchObject({ status: 'ok', partial: true });
    const audit = auditText(h);
    expect(audit).toContain('legba.screen_read_only_refused');
    for (const w of ROW_WORDS) expect(audit).not.toContain(w);
  });

  it('result_carries_local_only', async () => {
    const tagged = setup(inboxScreens([{ ...PAGE1, localOnly: true }]));
    const a = await readList(request({ pages: 1 }), tagged.deps);
    expect(a).toMatchObject({ status: 'ok', localOnly: true });
    const plain = setup(inboxScreens([PAGE1]));
    const b = await readList(request({ pages: 1 }), plain.deps);
    expect(b).toMatchObject({ status: 'ok', localOnly: false });
    // The owner's local policy for the app counts too, whatever the core tagged.
    const local = setup(inboxScreens([PAGE1]));
    const c = await readList(request({ pages: 1 }), { ...local.deps, policyOf: (s) => (s === 'gmail' ? 'local' : 'online') });
    expect(c).toMatchObject({ status: 'ok', localOnly: true });
  });

  it('weekday_named_senders_stay_senders', () => {
    const frame = { x: 0, y: 0, w: 10, h: 10 };
    const yesterday = Date.parse('2026-10-20T00:00:00Z');
    const [chat] = itemsFromRows(WHATSAPP, [{ id: 1, frame, texts: ['Sam', 'Salut', '10:42'] }], NOW, TZ, yesterday);
    expect(chat).toMatchObject({ from: 'Sam', text: 'Salut', at: Date.parse('2026-10-21T09:42:00Z') });
    const [mail] = itemsFromRows(GMAIL, [{ id: 1, frame, texts: ['Mon', 'Objet', 'x', '10:42'] }], NOW, TZ, 0);
    expect(mail).toMatchObject({ from: 'Mon', subject: 'Objet', text: 'x', at: Date.parse('2026-10-21T09:42:00Z') });
  });

  it('old_pinned_row_on_top_does_not_stop_the_scroll', async () => {
    const pinned = inbox([
      ['Koffi', 'Épinglé', 'Ancien', '1 oct.'],
      ['Awa', 'Dîner', 'On se voit ce soir ?', '09:15'],
    ]);
    const next = inbox([['Zinsou', 'Photos', 'Les photos du week-end', '08:01']]);
    const { h, deps } = setup(inboxScreens([pinned, next]));
    const res = await readList(request(), deps);
    expect(calls(h, 'screen.act').length).toBeGreaterThanOrEqual(1);
    if (res.status !== 'ok') throw new Error('read failed');
    expect(res.items.map((i) => i.subject)).toEqual(['Dîner', 'Photos']);
  });
});
