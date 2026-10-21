import { createHash } from 'node:crypto';
import type { z } from 'zod';
import type { BannerWatchRule, notifications } from '@ifa/protocol';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { log } from '../log.js';
import type { SettingsReader } from '../tools/types.js';
import { CATALOG, type CatalogId } from './catalog.js';
import { NOTICE_TITLE_FR } from './playbooks.fr.js';
import { legacyPolicyOf, type PolicyOf } from './policy.js';
import { loadLocalOnlySources } from '../legba/untrusted.js';
import { settingsFromDb } from '../tools/registry.js';
import type { RpcServer } from '../rpc/server.js';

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

/** Port: pre-merge, audit-only ([`auditNoticeSink`]); Task 12 plugs triage + `submitNotice`. */
export type NoticeSink = (n: ExternalNotice) => void;

/** Catalog apps whose banners can be watched (owner decision 6). */
const BANNER_APPS: readonly CatalogId[] = ['gmail', 'whatsapp'];
const RANK = { refuse: 2, local: 1, online: 0 } as const;

export function bannerToNotice(b: NoticeBanner): ExternalNotice {
  const label = CATALOG.find((a) => a.source === b.source)?.labelFr ?? b.source;
  const id = createHash('sha256').update(JSON.stringify([b.source, b.at, b.title, b.body])).digest('hex').slice(0, 32);
  return { id, source: b.source, at: b.at, title: NOTICE_TITLE_FR(label), body: b.body, sender: b.title, speechUnsafe: true };
}

/** Pre-merge sink: the source only is audited (never the text), then the notice is dropped. */
export function auditNoticeSink(db: Db): NoticeSink {
  return (n) => appendAudit(db, { actor: 'system', action: 'tasks.banner', payload: { source: n.source } });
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
 * `notice` hands a core banner to the sink. Policy port: `legacyPolicyOf` until the step 6
 * merge (Task 12: `sourcePolicy`, sink: triage + `submitNotice`).
 */
export function watchBanners(server: Pick<RpcServer, 'request'>, db: Db, sink: NoticeSink = auditNoticeSink(db)) {
  const policyOf = legacyPolicyOf(() => loadLocalOnlySources(db));
  const settings = settingsFromDb(db);
  return {
    sync: (): void => void syncBannerWatch(server, bannerWatchRules(policyOf, settings)),
    notice: (b: NoticeBanner): void => sink(bannerToNotice(b)),
  };
}
