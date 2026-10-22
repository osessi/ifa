import { createHash, randomUUID } from 'node:crypto';
import { ScreenErrorCode, type AgentEventMessage, type ScreenAction } from '@ifa/protocol';
import { ScreenSessionState, screenGate, type ScreenObservation, type ScreenTrigger } from '../legba/screen.js';
import { RemoteError } from '../rpc/server.js';
import type { ScreenDeps } from '../screen/loop.js';
import { gate } from '../legba/gate.js';
import { sourcesOfObservation, type CatalogApp } from './catalog.js';
import { sensitiveApps } from './policy.js';
import { rowsFromTree, type Row } from './rows.js';
import { dayKey, parseListTime, type ListTime } from './time.js';

export const READ_ITEMS_MAX = 100;
export const READ_POLL_MS = 500;
export const READ_LOAD_MS = 10_000;
const READ_PAGES_MAX = 5;
const SCROLL_LINES = 10;
const ITEM_TEXT_CHARS = 2000;
/** Sign-in pages: an unattended read never logs in. */
const SIGN_IN_HOSTS = ['accounts.google.com'];
/** Signed-out screens (sign-in form, « link a device » QR), French and English, folded. */
export const SIGNED_OUT_MARKERS = [
  'se connecter',
  'connectez-vous',
  'scannez le code qr',
  'code qr',
  'associer un appareil',
  'utiliser whatsapp sur votre ordinateur',
  'sign in',
  'log in',
  'scan the qr code',
  'qr code',
  'link a device',
  'link with phone number',
  'use whatsapp on your computer',
];
/** Row texts that only mark a row unread: never a sender or a subject. */
const UNREAD_MARKERS = new Set(['non lu', 'non lus', 'non lue', 'non lues', 'unread']);

/** One read list row: exactly the fields of step 6's `RecapItem`. Screen text, so never trusted. */
export interface ScreenReadItem {
  sourceId: string;
  externalId: string;
  at: number;
  kind: 'message' | 'email' | 'event';
  from: string | null;
  subject: string | null;
  text: string;
  trusted: false;
}

export interface ReadRequest {
  /** `null`: the window already in front, whatever its app (no start). */
  app: CatalogApp | null;
  since: number;
  /** Screens read at most, 1..5. */
  pages: number;
  trigger: ScreenTrigger;
  announceFr: string | null;
  signal: AbortSignal;
  /** The calling turn (`screen_read`); none: the read is its own turn and ends it. */
  turnId?: string;
}

export type ReadResult =
  | {
      status: 'ok';
      items: ScreenReadItem[];
      partial: boolean;
      /** App read, as shown on screen. */
      appName: string;
      /** Every source seen on screen (the app's own included), for the caller's routing. */
      sources: string[];
      /** Only an on-device model may see the items: the core tagged an observation local-only, or the app's policy is local. */
      localOnly: boolean;
    }
  | { status: 'unavailable'; reason: 'not_signed_in' | 'interrupted' | 'busy' | 'no_permission' | 'refused' | 'error' };

export type ReadDeps = Pick<ScreenDeps, 'core' | 'db' | 'broker' | 'emit' | 'settings' | 'interrupts' | 'policy' | 'appsOpen' | 'policyOf' | 'now' | 'jobs'> & {
  timeZone: () => string;
};

const fold = (s: string) =>
  s
    .normalize('NFD')
    .replace(/\p{M}/gu, '')
    .toLowerCase()
    .replace(/\s+/g, ' ')
    .trim();
const cut = (s: string, max: number) => Array.from(s).slice(0, max).join('');

/** What an item needs from its app (a catalog app, or the front window). */
type ItemApp = Pick<CatalogApp, 'source' | 'itemKind'> & { id: string };
type KindedApp = ItemApp & { itemKind: ScreenReadItem['kind'] };
/** Items of a front-window read: messages of no known source. */
const FRONT: KindedApp = { id: 'front', source: 'screen', itemKind: 'message' };

/** One row as an item, with the time it showed (`null`: none, read as now). */
function rowItem(app: KindedApp, row: Row, now: Date, timeZone: string) {
  // The time column is rightmost: the last text that reads as a time (a sender « Sam » stays a sender).
  let time: ListTime | null = null;
  let timeIndex = -1;
  for (let i = row.texts.length - 1; i >= 0 && time === null; i--) {
    time = parseListTime(row.texts[i]!, now, timeZone);
    if (time) timeIndex = i;
  }
  const timeText = row.texts[timeIndex] ?? '';
  const rest = row.texts.filter((t, i) => i !== timeIndex && !UNREAD_MARKERS.has(fold(t)));
  const from = rest.shift() ?? null;
  const subject = app.itemKind === 'email' ? (rest.shift() ?? null) : null;
  const externalId = createHash('sha256')
    .update(JSON.stringify([app.id, from, subject, timeText]))
    .digest('hex')
    .slice(0, 32);
  const item: ScreenReadItem = {
    sourceId: app.source,
    externalId,
    at: time?.at ?? now.getTime(),
    kind: app.itemKind,
    from,
    subject,
    text: cut(rest.join(' — '), ITEM_TEXT_CHARS),
    trusted: false,
  };
  return { item, time };
}

/** Older than `since`: by the minute, or by the calendar day when the row shows only a day. */
const olderThan = (time: ListTime | null, since: number, timeZone: string) =>
  time !== null && (time.precision === 'day' ? dayKey(time.at, timeZone) < dayKey(since, timeZone) : time.at < since);

const withKind = (app: ItemApp): KindedApp | null => (app.itemKind === null ? null : (app as KindedApp));

/**
 * Items of the visible rows: the last text that reads as a time gives `at` (none: now), `from`
 * the first other text, `subject` the second one for emails, `text` the rest. Rows older than
 * `since` are dropped; at most `READ_ITEMS_MAX`. Ids are stable from one read to the next.
 */
export function itemsFromRows(app: ItemApp, rows: readonly Row[], now: Date, timeZone: string, since: number): ScreenReadItem[] {
  const kinded = withKind(app);
  if (!kinded) return [];
  const items: ScreenReadItem[] = [];
  for (const row of rows) {
    const { item, time } = rowItem(kinded, row, now, timeZone);
    if (!olderThan(time, since, timeZone)) items.push(item);
    if (items.length >= READ_ITEMS_MAX) break;
  }
  return items;
}

const unavailable = (reason: Extract<ReadResult, { status: 'unavailable' }>['reason']): ReadResult => ({ status: 'unavailable', reason });

function hostOf(url: string | null): string | null {
  if (!url || !URL.canParse(url)) return null;
  return new URL(url).hostname.toLowerCase();
}

const signedOutShown = (obs: ScreenObservation) => {
  const texts = [obs.windowTitle ?? '', ...(obs.ax ?? []).filter((n) => !n.secure && !n.masked).flatMap((n) => [n.label, n.value ?? ''])].map(fold);
  return texts.some((t) => SIGNED_OUT_MARKERS.some((m) => t.includes(m)));
};

/** Waits `ms`, or less when `signal` aborts. */
const pause = (ms: number, signal: AbortSignal) =>
  new Promise<void>((resolve) => {
    const done = () => {
      clearTimeout(timer);
      signal.removeEventListener('abort', done);
      resolve();
    };
    const timer = setTimeout(done, ms);
    signal.addEventListener('abort', done, { once: true });
  });

/**
 * Reads an app's list from the accessibility tree, with no model and no screenshot: opens the
 * catalog start, waits for the list, reads the visible rows, scrolls down (navigate only, through
 * Legba in a read-only session) until `pages`, no new row, or the bottom row older than `since`. Never
 * opens a conversation, never logs in. The owner's app comes back only after a normal end.
 */
export async function readList(req: ReadRequest, deps: ReadDeps): Promise<ReadResult> {
  const app = req.app;
  if (app?.itemKind === null) return unavailable('error');
  if (app && deps.policyOf(app.source) === 'refuse') return unavailable('refused');
  const itemApp = app ?? FRONT;
  const pages = Math.min(READ_PAGES_MAX, Math.max(1, Math.trunc(req.pages)));
  const now = (deps.now ?? (() => new Date()))();
  const timeZone = deps.timeZone();
  const ownTurn = req.turnId === undefined;
  const turnId = req.turnId ?? `read-${randomUUID()}`;
  const stop = new AbortController();
  const halt = () => stop.abort();
  const stopped = () => stop.signal.aborted;
  if (req.signal.aborted) return unavailable('interrupted');
  req.signal.addEventListener('abort', halt, { once: true });

  const emit = (ev: Omit<Extract<AgentEventMessage, { kind: 'screen' }>, 'turnId'>) => deps.emit({ ...ev, turnId });
  const found = new Map<string, ScreenReadItem>();
  let pagesRead = 0;
  let sessionId: string | null = null;
  let unwatch = () => {};
  let normalEnd = false;
  let announced = false;
  const sources = new Set<string>(app ? [app.source] : []);
  // Local-only: the core tagged an observation so, or the owner's policy keeps this app local.
  let localOnly = app !== null && deps.policyOf(app.source) === 'local';
  let appName = app?.labelFr ?? '';
  /** The front window's app, set by the first observation of a front-window read. */
  let frontKey: string | null = null;
  const ok = (partial: boolean): ReadResult => ({ status: 'ok', items: [...found.values()], partial, appName, sources: [...sources], localOnly });
  const cutShort = (): ReadResult => (pagesRead > 0 ? ok(true) : unavailable('interrupted'));
  const refusedOn = (obs: ScreenObservation) => sourcesOfObservation(obs).some((s) => deps.policyOf(s) === 'refuse');
  const showsApp = (obs: ScreenObservation) => {
    if (app) return sourcesOfObservation(obs).includes(app.source);
    const key = obs.app.bundleId ?? obs.app.name;
    frontKey ??= key;
    return key === frontKey;
  };
  const observe = async (sid: string) => {
    const obs = await deps.core.request('screen.observe', { sessionId: sid, image: false, ax: true });
    for (const s of sourcesOfObservation(obs)) sources.add(s);
    if (obs.localOnly) localOnly = true;
    if (!app && frontKey === null) appName = obs.app.name;
    return obs;
  };

  try {
    // A refused app is never opened (backstop: the core refuses its capture).
    if (app && deps.policyOf(app.source) === 'refuse') return unavailable('refused');
    const perms = await deps.core.request('screen.permissions', {});
    if (perms.accessibility !== 'granted') return unavailable('no_permission');
    if (stopped()) return cutShort();
    // Announced first: the bubble shows the read, and the core knows its turn before the session starts.
    emit({ kind: 'screen', state: 'started', ...(req.announceFr ? { summary: cut(req.announceFr, 400) } : {}) });
    announced = true;
    const start = { turnId, apps: sensitiveApps(deps.policyOf), restoreFront: true };
    sessionId = (await deps.core.request('screen.session.start', start)).sessionId;
    const sid = sessionId;
    unwatch = deps.interrupts.watch(sid, halt);
    const gateDeps = { db: deps.db, policy: deps.policy(), broker: deps.broker, core: deps.core, signal: stop.signal };

    // Trusted start: the catalog start page (core allowlist) or the app through `apps_open`.
    const target = app?.start();
    if (!target) {
      // Front window: nothing to open.
    } else if (target.kind === 'url') {
      await deps.core.request('screen.open_url', { sessionId: sid, url: target.url });
    } else {
      // A switched-off « system » module opens no app.
      if (!deps.appsOpen) return unavailable('refused');
      const input = { name: target.name };
      const verdict = await gate({ turnId, callId: 'read_start', spec: deps.appsOpen, input, trigger: req.trigger, tainted: false }, gateDeps);
      if (stopped()) return cutShort();
      if (verdict.verdict !== 'run') return unavailable('refused');
      await deps.appsOpen.run(input, { turnId, callId: 'read_start', signal: stop.signal, taint: { tainted: false, localOnly }, conversationId: '' });
    }

    // Wait for the list (or a sign-in screen).
    // The injected clock (tests: a clock that moves on each look), the wall clock otherwise.
    const clock = () => (deps.now ?? (() => new Date()))().getTime();
    const deadline = clock() + READ_LOAD_MS;
    let obs: ScreenObservation;
    let rows: Row[];
    for (;;) {
      if (stopped()) return cutShort();
      obs = await observe(sid);
      if (refusedOn(obs)) return unavailable('refused');
      const host = hostOf(obs.url);
      if (host && SIGN_IN_HOSTS.includes(host)) {
        normalEnd = true;
        return unavailable('not_signed_in');
      }
      if (showsApp(obs)) {
        const nodes = obs.ax ?? [];
        rows = rowsFromTree(nodes);
        const listShown = rows.length > 0 && nodes.some((n) => n.role === 'AXRow' || n.role === 'AXCell');
        if (app && !listShown && signedOutShown(obs)) {
          normalEnd = true;
          return unavailable('not_signed_in');
        }
        // A front window shows what it shows: no list to wait for.
        if (rows.length > 0 || !app) break;
      }
      if (clock() >= deadline) return unavailable('error');
      await pause(READ_POLL_MS, stop.signal);
    }

    const session = new ScreenSessionState(req.trigger, { readOnly: true });
    const seen = new Set<string>();
    for (let page = 1; ; page++) {
      let fresh = 0;
      for (const row of rows) {
        const key = row.texts.join('\u0000');
        if (!seen.has(key)) {
          seen.add(key);
          fresh++;
        }
        const [item] = itemsFromRows(itemApp, [row], now, timeZone, req.since);
        if (item && found.size < READ_ITEMS_MAX) found.set(item.externalId, item);
      }
      // Pinned or priority rows on top can be old: the bottom row (the oldest shown) decides.
      const older = rows.length > 0 && itemsFromRows(itemApp, [rows.at(-1)!], now, timeZone, req.since).length === 0;
      if (fresh > 0) pagesRead++;
      if (stopped()) return cutShort();
      if (page >= pages || older || fresh === 0 || found.size >= READ_ITEMS_MAX) break;

      // Scroll down at the list's middle row: a navigate step, refused without a card if it is anything else.
      const action: ScreenAction = { kind: 'scroll', target: { kind: 'element', id: rows[Math.floor(rows.length / 2)]!.id }, dx: 0, dy: SCROLL_LINES };
      const classify = await deps.core.request('screen.classify', { sessionId: sid, snapshotId: obs.snapshotId, action });
      const verdict = await screenGate({ turnId, callId: `read_scroll_${page}`, snapshotId: obs.snapshotId, action, classify, session }, gateDeps);
      if (verdict.verdict !== 'run') return ok(true);
      if (stopped()) return cutShort();
      await deps.core.request('screen.act', { sessionId: sid, snapshotId: obs.snapshotId, action, declaredRisk: verdict.approvedRisk });
      if (stopped()) return cutShort();
      obs = await observe(sid);
      if (refusedOn(obs)) return unavailable('refused');
      // Another app came to the front: stop with what was read.
      if (!showsApp(obs)) return ok(true);
      rows = rowsFromTree(obs.ax ?? []);
    }
    if (stopped()) return cutShort();
    normalEnd = true;
    return ok(false);
  } catch (e) {
    if (stopped()) return cutShort();
    if (e instanceof RemoteError) {
      if (e.code === ScreenErrorCode.Interrupted) return cutShort();
      if (e.code === ScreenErrorCode.PermissionMissing) return unavailable('no_permission');
      if (e.code === ScreenErrorCode.Privacy) return unavailable('refused');
    }
    return pagesRead > 0 ? ok(true) : unavailable('error');
  } finally {
    req.signal.removeEventListener('abort', halt);
    unwatch();
    if (sessionId !== null) {
      const restore = normalEnd && !stopped();
      await deps.core.request('screen.session.end', { sessionId, ...(restore ? { restoreFront: true } : {}) }).catch(() => {});
    }
    if (announced) {
      emit({ kind: 'screen', state: 'ended' });
      // The read's own turn is over, for the core and the bubble.
      if (ownTurn) deps.emit({ kind: 'state', state: 'done', turnId });
    }
  }
}
