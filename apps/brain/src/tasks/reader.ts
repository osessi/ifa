import type { CoreClient } from '../tools/types.js';
import { catalogApp, type CatalogApp, type Start } from './catalog.js';
import { READ_FR } from './playbooks.fr.js';
import { strictestSource } from './policy.js';
import { readList, type ReadDeps, type ReadRequest, type ReadResult, type ScreenReadItem } from './read.js';
import type { ScreenApp, ScreenReader } from '../daily/recap/screen.js';

/** A read waiting longer than this for the screen gives up (`busy`). */
export const READ_QUEUE_MS = 60_000;
/** Screens read per app for the recap (the read also stops at `since`). */
const RECAP_PAGES = 3;
const WHATSAPP_WEB: Start = { kind: 'url', url: 'https://web.whatsapp.com/' };

export type { ScreenApp };

type Reason = Extract<ReadResult, { status: 'unavailable' }>['reason'];

/** A recap read that could not happen (step 6 maps any throw to `unavailable('error')`). */
export class ReadUnavailable extends Error {
  constructor(readonly reason: Reason | 'off') {
    super(`screen read unavailable: ${reason}`);
    this.name = 'ReadUnavailable';
  }
}

/** Triggers of turns the owner started (the others: scheduled or automation turns). */
export const isOwnerTrigger = (t: string | undefined) => t === 'text' || t === 'voice' || t === 'shortcut';

interface Waiter {
  owner: boolean;
  go(stop: AbortController): void;
}

/**
 * Screen reads, one at a time (FIFO, owner reads before scheduled ones). An owner screen task
 * (its session start goes through `guard`) stops the running read, and reads wait until its
 * session ends. While an owner agent turn runs (`ownerTurn`), only owner reads start: a scheduled
 * read would become the core's current turn and make the owner's turn stale. A waiting read
 * still gives up after `READ_QUEUE_MS`. The recap reads through `read`; `screen_read` through `readFor`.
 */
export class TaskReader implements ScreenReader {
  #deps: ReadDeps | null = null;
  #active: { owner: boolean; stop: AbortController } | null = null;
  #waiting: Waiter[] = [];
  #ownerSessions = new Set<string>();
  #ownerStarting = 0;
  #ownerTurns = 0;

  /** Wired by `screenTools` once the core and `apps_open` exist. */
  attach(deps: ReadDeps): void {
    this.#deps = deps;
  }

  /** Recap read (setting `tasks.recap_screen`, default `announce`): announced, never asks, its own turn. */
  async read(id: ScreenApp, since: number, signal: AbortSignal): Promise<ScreenReadItem[]> {
    const deps = this.#need();
    if (deps.settings.get('tasks.recap_screen') === 'off') throw new ReadUnavailable('off');
    const app = catalogApp(id)!;
    const req = { app, since, pages: RECAP_PAGES, trigger: 'schedule', announceFr: READ_FR.announce(app.labelFr), signal } as const;
    const res = await this.readFor(req, false, { job: false });
    if (res.status !== 'ok') throw new ReadUnavailable(res.reason);
    // Items are routed by their source: the strictest one seen on screen. A local-only read whose
    // strictest source is still online cannot be routed local, so it is dropped (fail closed).
    const source = strictestSource(res.sources, deps.policyOf) ?? app.source;
    if (res.localOnly && deps.policyOf(source) === 'online') throw new ReadUnavailable('refused');
    return source === app.source ? res.items : res.items.map((i) => ({ ...i, sourceId: source }));
  }

  /**
   * Queued read; `owner`: the owner asked for it (it goes first and stops a scheduled read). A read no owner started
   * shows a panel job with the catalog name (`job: false`: the recap's reads, already the recap's job).
   */
  async readFor(req: ReadRequest, owner: boolean, opts: { job?: boolean } = {}): Promise<ReadResult> {
    const deps = this.#need();
    const stop = await this.#acquire(owner, req.signal);
    if (!(stop instanceof AbortController)) return { status: 'unavailable', reason: stop };
    const job = opts.job !== false && !isOwnerTrigger(req.trigger) ? (deps.jobs?.start('screen_task', READ_FR.job(req.app?.labelFr ?? null)) ?? null) : null;
    try {
      const app = req.app?.id === 'whatsapp' ? await this.#whatsapp(req.app, deps) : req.app;
      return await readList({ ...req, app, signal: AbortSignal.any([req.signal, stop.signal]) }, deps);
    } finally {
      job?.end();
      this.#active = null;
      this.#next();
    }
  }

  /** The service: an owner agent turn started (`true`) or ended; its start stops a running scheduled read. */
  ownerTurn(active: boolean): void {
    if (active) {
      this.#ownerTurns++;
      if (this.#active && !this.#active.owner) this.#active.stop.abort();
    } else {
      this.#ownerTurns = Math.max(0, this.#ownerTurns - 1);
      this.#next();
    }
  }

  /** The core for owner screen tasks: a session start stops the running read; reads wait for its end. */
  guard(core: CoreClient): CoreClient {
    const request = async (method: string, params: Record<string, unknown>) => {
      const call = () => core.request(method as never, params as never) as Promise<unknown>;
      if (method === 'screen.session.start') {
        this.#ownerStarting++;
        this.#active?.stop.abort();
        try {
          const r = (await call()) as { sessionId: string };
          this.#ownerSessions.add(r.sessionId);
          return r;
        } finally {
          this.#ownerStarting--;
          this.#next();
        }
      }
      if (method === 'screen.session.end') {
        try {
          return await call();
        } finally {
          this.#ownerSessions.delete(String(params.sessionId));
          this.#next();
        }
      }
      return call();
    };
    return { request: request as CoreClient['request'] };
  }

  #need(): ReadDeps {
    if (!this.#deps) throw new ReadUnavailable('error');
    return this.#deps;
  }

  /** WhatsApp client (`tasks.whatsapp_client`, default `auto`: Desktop when installed, else Web). */
  async #whatsapp(app: CatalogApp, deps: ReadDeps): Promise<CatalogApp> {
    const choice = deps.settings.get('tasks.whatsapp_client');
    const web = { ...app, start: () => WHATSAPP_WEB };
    if (choice === 'web') return web;
    if (choice === 'desktop') return app;
    try {
      const { bundleId } = await deps.core.request('apps.resolve', { name: 'WhatsApp' });
      return app.bundles.includes(bundleId) ? app : web;
    } catch {
      return web;
    }
  }

  #acquire(owner: boolean, signal: AbortSignal): Promise<AbortController | 'busy' | 'interrupted'> {
    if (signal.aborted) return Promise.resolve('interrupted');
    // Owner tasks take priority over scheduled reads.
    if (owner && this.#active && !this.#active.owner) this.#active.stop.abort();
    return new Promise((resolve) => {
      const settle = (v: AbortController | 'busy' | 'interrupted') => {
        clearTimeout(timer);
        signal.removeEventListener('abort', onAbort);
        this.#waiting = this.#waiting.filter((x) => x !== w);
        resolve(v);
      };
      const w: Waiter = { owner, go: settle };
      const timer = setTimeout(() => settle('busy'), READ_QUEUE_MS);
      const onAbort = () => settle('interrupted');
      signal.addEventListener('abort', onAbort, { once: true });
      const at = owner ? this.#waiting.findIndex((x) => !x.owner) : -1;
      if (at < 0) this.#waiting.push(w);
      else this.#waiting.splice(at, 0, w);
      this.#next();
    });
  }

  /** Hands the screen to the next waiting read, when no read and no owner session holds it (see `ownerTurn`). */
  #next(): void {
    if (this.#active || this.#ownerSessions.size > 0 || this.#ownerStarting > 0) return;
    // Owner waiters are queued first: when the head is not one, none is.
    const w = this.#waiting[0];
    if (!w || (!w.owner && this.#ownerTurns > 0)) return;
    const stop = new AbortController();
    this.#active = { owner: w.owner, stop };
    w.go(stop);
  }
}
