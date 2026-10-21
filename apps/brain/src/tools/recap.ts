import { importanceCategorySchema } from '@ifa/protocol';
import { z } from 'zod';
import { entryRule, lastSpokenEntry } from '../daily/recap/compose.js';
import { IMPORTANT_CATEGORIES, senderKey, type MuteRule } from '../daily/recap/triage.js';
import { CATEGORY_LABELS_FR, SOURCE_LABELS_FR } from '../daily/phrases.fr.js';
import { dailyOf } from './reminders.js';
import { ToolError, type ToolDeps, type ToolSpec } from './types.js';

/** `recap.spoken_max_items`: entries the recap speaks one by one (default 3). */
export function spokenMaxItems(settings: ToolDeps['settings']): number {
  const v = settings.get('recap.spoken_max_items');
  return typeof v === 'number' && Number.isInteger(v) && v >= 0 && v <= 20 ? v : 3;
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

/** Categories the agent may not mute: what the recap exists to tell, and the owner's own reminders and tasks. */
const GUARDED_CATEGORIES: ReadonlySet<string> = new Set([...IMPORTANT_CATEGORIES, 'reminder', 'task']);

/**
 * A rule the agent may write. A whole important category, or a whole source, could silence what matters: an injected
 * item could ask for that, so only the panel button (`recap.feedback`, the owner's click) writes such rules.
 */
const tooBroad = (r: MuteRule) => (r.category !== null && GUARDED_CATEGORIES.has(r.category)) || (r.source !== null && r.senderKey === null && r.category === null);

/** The rule of the request: explicit fields, else the entry named, else the last entry the latest recap spoke. */
function ruleOf(i: MuteInput, deps: ToolDeps): MuteRule {
  if (i.sender !== undefined || i.category !== undefined || i.source !== undefined) {
    const rule = { source: i.source ?? null, senderKey: i.sender !== undefined ? senderKey(i.sender) || null : null, category: i.category ?? null };
    if (rule.source === null && rule.senderKey === null && rule.category === null) throw new ToolError('invalid', 'Rien à faire taire.');
    return rule;
  }
  const recap = dailyOf(deps).recap();
  const entry =
    i.entry_id !== undefined ? (recap?.entries.find((e) => e.id === i.entry_id) ?? null) : recap && lastSpokenEntry(recap, spokenMaxItems(deps.settings));
  if (!entry) throw new ToolError('not_found', i.entry_id !== undefined ? 'Entrée introuvable dans le dernier récapitulatif.' : 'Aucun récapitulatif récent.');
  return entryRule(entry, null)!;
}

/** « Ne plus parler de cet expéditeur sur Gmail… »: never the sender's name (external text). */
function describe(r: MuteRule): string {
  const what = [
    r.senderKey !== null ? 'de cet expéditeur' : null,
    r.category !== null ? `de la catégorie « ${CATEGORY_LABELS_FR[r.category] ?? r.category} »` : null,
  ].filter((x) => x !== null);
  const where = r.source !== null ? `${what.length ? 'sur' : 'de la source'} ${SOURCE_LABELS_FR[r.source] ?? r.source}` : null;
  return `Ne plus parler ${[...what, where].filter((x) => x !== null).join(' ')} dans les récapitulatifs`;
}

export function recapMuteTool(deps: ToolDeps): ToolSpec<MuteInput, MuteOutput> {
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
        return describe(ruleOf(i, deps));
      } catch {
        return 'Ne plus en parler dans les récapitulatifs';
      }
    },
    async run(i) {
      const rule = ruleOf(i, deps);
      if (tooBroad(rule)) throw new ToolError('too_broad', 'Pour ne plus entendre toute une catégorie importante ou toute une source, utilisez le bouton « Ne plus m’en parler » du panneau.');
      const muted = (['sender', 'category', 'source'] as const).filter((k) => (k === 'sender' ? rule.senderKey : rule[k]) !== null);
      return { rule_id: dailyOf(deps).addMuteRule(rule, 'agent'), muted };
    },
    async undo(out) {
      if (!dailyOf(deps).deleteRule(out.rule_id, 'agent')) throw new ToolError('undo_unavailable', 'Annulation impossible.');
    },
  };
}
