import { createHash } from 'node:crypto';
import type { z } from 'zod';
import type { BannerWatchRule, notifications } from '@ifa/protocol';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { log } from '../log.js';
import type { SettingsReader } from '../tools/types.js';
import { CATALOG, type CatalogId } from './catalog.js';
import { NOTICE_TITLE_FR } from './playbooks.fr.js';
import { settingsPolicyOf, type PolicyOf } from './policy.js';
import { settingsFromDb } from '../tools/registry.js';
import type { RpcServer } from '../rpc/server.js';
import type { Notice } from '../daily/notices.js';
import { listRules } from '../daily/repo.js';
import { applyRules, triage, type TriageDeps } from '../daily/recap/triage.js';
import type { RecapItem } from '../daily/recap/types.js';

/** `notice.banner` from the core (already filtered: denied apps, codes, rate). */
export type NoticeBanner = z.output<(typeof notifications)['notice.banner']['params']>;

/** Step 6's `Notice` without `importance` (triage adds it after the merge, Task 12). */
export type ExternalNotice = {
  /** `^[A-Za-z0-9_-]{1,48}$` */
  id: string;
  source: string;
  at: number;
  title: string;
  body: string | null;
  sender: string | null;
  /** Banner text is untrusted: shown on cards, never spoken verbatim. */
  speechUnsafe: true;
};

/** Where a banner notice goes: triage then `DailyService.submitNotice` ([`triagedNoticeSink`]), else audit only. */
export type NoticeSink = (n: ExternalNotice) => Promise<void> | void;

/** Catalog apps whose banners can be watched (owner decision 6). */
const BANNER_APPS: readonly CatalogId[] = ['gmail', 'whatsapp'];
const RANK = { refuse: 2, local: 1, online: 0 } as const;

export function bannerToNotice(b: NoticeBanner): ExternalNotice {
  const label = CATALOG.find((a) => a.source === b.source)?.labelFr ?? b.source;
  const id = createHash('sha256').update(JSON.stringify([b.source, b.at, b.title, b.body])).digest('hex').slice(0, 32);
  return { id, source: b.source, at: b.at, title: NOTICE_TITLE_FR(label), body: b.body, sender: b.title, speechUnsafe: true };
}

/**
 * A banner, classified alone (one untrusted item per call; a local source only reaches the local model), then handed
 * to the deliverer as important or normal. A muted sender is dropped before any model sees it.
 */
export function triagedNoticeSink(deps: {
  db: Db;
  settings: SettingsReader;
  pick: TriageDeps['pick'];
  submit: (n: Notice) => Promise<void>;
  now?: () => number;
}): NoticeSink {
  return async (n) => {
    const item: RecapItem = { sourceId: n.source, externalId: `notice:${n.id}`, at: n.at, kind: 'notice', from: n.sender, subject: null, text: n.body ?? '', trusted: false };
    if (applyRules([item], listRules(deps.db)).kept.length === 0) {
      appendAudit(deps.db, { actor: 'system', action: 'notice.muted', payload: { id: n.id, source: n.source } });
      return;
    }
    let important = false;
    try {
      const [t] = await triage([item], { db: deps.db, settings: deps.settings, pick: deps.pick, recapId: `notice-${n.id}`, now: deps.now ?? Date.now });
      important = t?.important === true;
    } catch (e) {
      log.warn('notice triage failed:', e instanceof Error ? e.name : 'error');
    }
    await deps.submit({ ...n, importance: important ? 'important' : 'normal' });
  };
}

/** Sink before the daily service exists: the source only is audited (never the text), then the notice is dropped. */
export function auditNoticeSink(db: Db): NoticeSink {
  return (n) => {
    appendAudit(db, { actor: 'system', action: 'tasks.banner', payload: { source: n.source } });
  };
}

/**
 * Watch list for `banners.watch`: Gmail and WhatsApp when `tasks.banners[id]` is not `false`
 * (on by default) and their policy is not `refuse`; strictest first (the core takes the first match).
 */
export function bannerWatchRules(policyOf: PolicyOf, settings: SettingsReader): BannerWatchRule[] {
  const raw = settings.get('tasks.banners');
  const switches = raw && typeof raw === 'object' ? (raw as Record<string, unknown>) : {};
  return CATALOG.filter((a) => BANNER_APPS.includes(a.id) && switches[a.id] !== false && policyOf(a.source) !== 'refuse')
    .map((a) => ({ source: a.source, names: [...a.names], hosts: [...a.hosts] }))
    .sort((x, y) => RANK[policyOf(y.source)] - RANK[policyOf(x.source)]);
}

/** Whether `source` is a banner source at all, and whether its banners are watched now (notice automations). */
export function bannerSourceState(source: string, settings: SettingsReader): 'watched' | 'not_watched' | 'unsupported' {
  if (!CATALOG.some((a) => BANNER_APPS.includes(a.id) && a.source === source)) return 'unsupported';
  return bannerWatchRules(settingsPolicyOf(settings), settings).some((r) => r.source === source) ? 'watched' : 'not_watched';
}

/** Settings whose change re-sends the watch list. */
export function isBannerSettingKey(key: string): boolean {
  return key === 'tasks.banners' || key === 'privacy.sources' || key === 'privacy.local_only_sources';
}

/** Sends the watch list; a core that cannot watch is not an error for the brain. */
export async function syncBannerWatch(
  core: { request(m: 'banners.watch', p: { rules: BannerWatchRule[] }): Promise<unknown> },
  rules: BannerWatchRule[],
): Promise<void> {
  try {
    await core.request('banners.watch', { rules });
  } catch (e) {
    log.warn('banner watch not sent:', e instanceof Error ? e.name : 'error');
  }
}

/**
 * Banner hooks of the brain: `sync` sends the watch list (brain start, banner settings changed),
 * `notice` hands a core banner to the sink. Policy: the owner's `sourcePolicy`.
 */
export function watchBanners(server: Pick<RpcServer, 'request'>, db: Db, sink: NoticeSink = auditNoticeSink(db)) {
  const settings = settingsFromDb(db);
  const policyOf = settingsPolicyOf(settings);
  return {
    sync: (): void => void syncBannerWatch(server, bannerWatchRules(policyOf, settings)),
    notice: (b: NoticeBanner): void =>
      void Promise.resolve(sink(bannerToNotice(b))).catch((e: unknown) => log.warn('notice not delivered:', e instanceof Error ? e.name : 'error')),
  };
}
