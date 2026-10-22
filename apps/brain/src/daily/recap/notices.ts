import type { Db } from '../../db/open.js';
import { sourcePolicy } from '../../legba/sources.js';
import type { SettingsReader } from '../../tools/types.js';
import { heldNotices } from '../repo.js';
import { capText, type RecapSource } from './types.js';

/**
 * Important notices held for the recap during the window. Each item keeps its app's source, so the triage applies
 * that source's policy; a notice whose source is now refused is dropped.
 */
export function noticesSource(deps: { db: Db; settings: SettingsReader }): RecapSource {
  return {
    id: 'notices',
    kind: 'internal',
    labelFr: 'Notifications',
    async collect(w) {
      const items = heldNotices(deps.db, w.since)
        .filter((n) => n.importance === 'important' && n.at <= w.until && sourcePolicy(deps.settings, n.source) !== 'refuse')
        .map((n) => ({
          sourceId: n.source,
          externalId: `notice:${n.id}`,
          at: n.at,
          kind: 'notice' as const,
          from: n.sender,
          subject: n.title,
          text: capText(n.body ?? n.title),
          trusted: false,
        }));
      return { status: 'ok', items };
    },
  };
}
