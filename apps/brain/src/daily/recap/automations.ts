import type { Db } from '../../db/open.js';
import { AUTOMATION_LOCAL_SOURCE } from '../../legba/sources.js';
import { AUTOMATION_STATUS_FR } from '../phrases.fr.js';
import { recapRuns } from '../repo.js';
import { capText, type RecapSource } from './types.js';

/** Runs told per recap at most. */
const ITEMS_MAX = 100;
const RESULT_CHARS = 600;

/**
 * Automation runs finished in the window that no recap told yet: the owner's title, the status and the start of the
 * result. The result is model text drawn from what the run read: never trusted, and a run that touched a local-only
 * source keeps its result on this Mac (`AUTOMATION_LOCAL_SOURCE`, always `local`).
 */
export function automationsSource(deps: { db: Db }): RecapSource {
  return {
    id: 'automations',
    kind: 'internal',
    labelFr: 'Automatisations',
    async collect(w) {
      const items = recapRuns(deps.db, w.since, w.until, ITEMS_MAX).map((r) => {
        const label = AUTOMATION_STATUS_FR[r.status] ?? r.status;
        const result = r.result ? Array.from(r.result).slice(0, RESULT_CHARS).join('') : '';
        return {
          sourceId: r.localOnly ? AUTOMATION_LOCAL_SOURCE : 'automations',
          externalId: `automation:${r.id}`,
          at: r.endedAt ?? r.scheduledAt,
          kind: 'notice' as const,
          from: null,
          subject: r.title,
          text: capText(result ? `${label} — ${result}` : label),
          trusted: false,
          category: 'task' as const,
          automation: r.status as Exclude<typeof r.status, 'queued' | 'running'>,
        };
      });
      return { status: 'ok', items };
    },
  };
}
