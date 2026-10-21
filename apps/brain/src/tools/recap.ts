import { importanceCategorySchema, type RecapEntry } from '@ifa/protocol';
import { z } from 'zod';
import { entryRule, lastSpokenEntry } from '../daily/recap/compose.js';
import { IMPORTANT_CATEGORIES, senderKey, type MuteRule } from '../daily/recap/triage.js';
import { sanitizeSender } from '../daily/notices.js';
import { CATEGORY_LABELS_FR, RECAP_LOCAL_COUNT_FR, SOURCE_LABELS_FR } from '../daily/phrases.fr.js';
import { COLLECT_TIMEOUT_MS, recapSettings } from '../daily/recap/run.js';
import { TRIAGE_BUDGET_MS } from '../daily/recap/triage.js';
import { sourcePolicy } from '../legba/sources.js';
import { dailyOf } from './reminders.js';
import { ToolError, type ToolDeps, type ToolSpec } from './types.js';

/** `recap.spoken_max_items`: entries the recap speaks one by one (default 3). */
export function spokenMaxItems(settings: ToolDeps['settings']): number {
  return recapSettings(settings).spokenMaxItems;
}

// --- recap_now ---------------------------------------------------------------

interface NowOutput {
  recap_id: string;
  /** Entries of sources allowed online: their text, as untrusted content. */
  entries: { id: string; source: string; category: RecapEntry['category']; title: string; from: string | null; at: number; detail: string | null }[];
  /** Sources kept on this Mac: counts only, the text stays in the panel. */
  local: { source: string; count: number; important: number; note: string }[];
  unavailable: { source: string; status: string; reason: string | null }[];
}

export function recapNowTool(deps: ToolDeps): ToolSpec<Record<string, never>, NowOutput> {
  return {
    name: 'recap_now',
    description:
      'Fait le récapitulatif maintenant (« fais-moi le point », « quoi de neuf ? ») : il s’affiche et se dit tout seul. Rend les éléments des sources en ligne ; les sources gardées sur ce Mac ne donnent que des nombres (détails dans le panneau).',
    risk: 'read',
    sideEffects: false,
    output: 'untrusted',
    source: 'recap',
    input: z.object({}),
    // Every source at once, then the triage budget.
    timeoutMs: COLLECT_TIMEOUT_MS + TRIAGE_BUDGET_MS + 5_000,
    summarize: () => 'Faire le récapitulatif',
    async run() {
      const recap = await dailyOf(deps).runRecap('manual');
      const online = (source: string) => sourcePolicy(deps.settings, source) === 'online';
      const local = new Map<string, { count: number; important: number }>();
      for (const e of recap.entries) {
        if (online(e.sourceId)) continue;
        const c = local.get(e.sourceId) ?? { count: 0, important: 0 };
        c.count++;
        if (IMPORTANT_CATEGORIES.has(e.category)) c.important++;
        local.set(e.sourceId, c);
      }
      return {
        recap_id: recap.id,
        entries: recap.entries
          .filter((e) => online(e.sourceId))
          .map((e) => ({ id: e.id, source: e.sourceId, category: e.category, title: e.title, from: e.from, at: e.at, detail: e.detail })),
        local: [...local].map(([source, c]) => {
          const label = SOURCE_LABELS_FR[source] ?? source;
          return {
            source,
            ...c,
            note: c.important > 0 ? RECAP_LOCAL_COUNT_FR(c.important, label, true) : RECAP_LOCAL_COUNT_FR(c.count, label, false),
          };
        }),
        unavailable: recap.sources.filter((s) => s.status !== 'ok').map((s) => ({ source: s.id, status: s.status, reason: s.reason })),
      };
    },
  };
}

// --- recap_mute --------------------------------------------------------------

const muteInput = z.object({
  entry_id: z.string().min(1).max(64).optional().describe('Entrée du dernier récapitulatif.'),
  sender: z.string().trim().min(1).max(80).optional().describe('Expéditeur à ne plus mentionner.'),
  category: importanceCategorySchema.optional(),
  source: z
    .string()
    .regex(/^[a-z_]{1,32}$/)
    .optional()
    .describe('Source (gmail, whatsapp…).'),
});
type MuteInput = z.infer<typeof muteInput>;

interface MuteOutput {
  rule_id: number;
  /** Fields the rule sets; never their values (a sender is external text). */
  muted: ('sender' | 'category' | 'source')[];
}

/**
 * Categories the agent may not mute: what the recap exists to tell, the owner's own reminders and tasks, and `other`
 * (an injected request could ask to hide everything left unclassified).
 */
const GUARDED_CATEGORIES: ReadonlySet<string> = new Set([...IMPORTANT_CATEGORIES, 'reminder', 'task', 'other']);

/**
 * A rule the agent may write. A whole important category, or a whole source, could silence what matters: an injected
 * item could ask for that, so only the panel button (`recap.feedback`, the owner's click) writes such rules.
 */
const tooBroad = (r: MuteRule) => (r.category !== null && GUARDED_CATEGORIES.has(r.category)) || (r.source !== null && r.senderKey === null && r.category === null);

/** A rule and the sender name the owner confirms (shown on the card only, never spoken). */
interface Resolved {
  rule: MuteRule;
  sender: string | null;
}

/** The rule of the request: explicit fields, else the entry named, else the last entry the latest recap spoke. */
function ruleOf(i: MuteInput, deps: ToolDeps): Resolved {
  if (i.sender !== undefined || i.category !== undefined || i.source !== undefined) {
    const rule = { source: i.source ?? null, senderKey: i.sender !== undefined ? senderKey(i.sender) || null : null, category: i.category ?? null };
    if (rule.source === null && rule.senderKey === null && rule.category === null) throw new ToolError('invalid', 'Rien à faire taire.');
    return { rule, sender: i.sender ?? null };
  }
  const recap = dailyOf(deps).recap();
  const entry =
    i.entry_id !== undefined ? (recap?.entries.find((e) => e.id === i.entry_id) ?? null) : recap && lastSpokenEntry(recap, spokenMaxItems(deps.settings));
  if (!entry) throw new ToolError('not_found', i.entry_id !== undefined ? 'Entrée introuvable dans le dernier récapitulatif.' : 'Aucun récapitulatif récent.');
  return { rule: entryRule(entry, null)!, sender: entry.from };
}

/** « Ne plus parler de « Ana » sur Gmail… »: the name only when it is name-shaped (`sanitizeSender`). */
function describe({ rule: r, sender }: Resolved): string {
  const name = r.senderKey !== null ? sanitizeSender(sender) : null;
  const what = [
    r.senderKey !== null ? (name ? `de « ${name} »` : 'd’un expéditeur au nom non affichable') : null,
    r.category !== null ? `de la catégorie « ${CATEGORY_LABELS_FR[r.category] ?? r.category} »` : null,
  ].filter((x) => x !== null);
  const where = r.source !== null ? `${what.length ? 'sur' : 'de la source'} ${SOURCE_LABELS_FR[r.source] ?? r.source}` : null;
  return `Ne plus parler ${[...what, where].filter((x) => x !== null).join(' ')} dans les récapitulatifs`;
}

export function recapMuteTool(deps: ToolDeps): ToolSpec<MuteInput, MuteOutput> {
  // Resolved once per call (the loop hands `summarize` and `run` the same input): what the owner confirmed is what
  // is written, even if a newer recap lands in between.
  const resolved = new WeakMap<MuteInput, Resolved | ToolError>();
  const resolve = (i: MuteInput): Resolved => {
    let r = resolved.get(i);
    if (r === undefined) {
      try {
        r = ruleOf(i, deps);
      } catch (e) {
        if (!(e instanceof ToolError)) throw e;
        r = e;
      }
      resolved.set(i, r);
    }
    if (r instanceof ToolError) throw r;
    return r;
  };
  return {
    name: 'recap_mute',
    description:
      'Ne plus parler d’un expéditeur, d’une catégorie peu importante (démarchage, lettres d’information…) ou d’un expéditeur sur une source dans les récapitulatifs (« ne m’en parle plus »). Sans argument : la dernière chose dite par le dernier récapitulatif. Les catégories importantes et les sources entières se règlent dans le panneau.',
    // Changes what Ifa tells the owner: a click confirms it (always in a tainted turn, whatever the overrides).
    risk: 'local_write',
    sideEffects: true,
    output: 'trusted',
    input: muteInput,
    summarize: (i) => {
      try {
        return describe(resolve(i));
      } catch {
        return 'Ne plus en parler dans les récapitulatifs';
      }
    },
    async run(i) {
      const { rule } = resolve(i);
      if (tooBroad(rule)) throw new ToolError('too_broad', 'Pour ne plus entendre toute une catégorie importante ou toute une source, utilisez le bouton « Ne plus m’en parler » du panneau.');
      const muted = (['sender', 'category', 'source'] as const).filter((k) => (k === 'sender' ? rule.senderKey : rule[k]) !== null);
      return { rule_id: dailyOf(deps).addMuteRule(rule, 'agent'), muted };
    },
    async undo(out) {
      if (!dailyOf(deps).deleteRule(out.rule_id, 'agent')) throw new ToolError('undo_unavailable', 'Annulation impossible.');
    },
  };
}
