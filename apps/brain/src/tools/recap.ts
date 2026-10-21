import { importanceCategorySchema } from '@ifa/protocol';
import { z } from 'zod';
import { entryRule, lastSpokenEntry } from '../daily/recap/compose.js';
import { senderKey, type MuteRule } from '../daily/recap/triage.js';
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

export function recapMuteTool(deps: ToolDeps): ToolSpec<MuteInput, MuteOutput> {
  return {
    name: 'recap_mute',
    description:
      'Ne plus parler d’un expéditeur, d’une catégorie ou d’une source dans les récapitulatifs (« ne m’en parle plus »). Sans argument : la dernière chose dite par le dernier récapitulatif.',
    risk: 'read',
    sideEffects: true,
    output: 'trusted',
    input: muteInput,
    summarize: () => 'Ne plus en parler dans les récapitulatifs',
    async run(i) {
      const daily = dailyOf(deps);
      let rule: MuteRule | null;
      if (i.sender !== undefined || i.category !== undefined || i.source !== undefined) {
        rule = { source: i.source ?? null, senderKey: i.sender !== undefined ? senderKey(i.sender) || null : null, category: i.category ?? null };
      } else {
        const recap = daily.recap();
        const entry = i.entry_id !== undefined ? (recap?.entries.find((e) => e.id === i.entry_id) ?? null) : recap && lastSpokenEntry(recap, spokenMaxItems(deps.settings));
        if (!entry) throw new ToolError('not_found', i.entry_id !== undefined ? 'Entrée introuvable dans le dernier récapitulatif.' : 'Aucun récapitulatif récent.');
        rule = entryRule(entry, null);
      }
      if (!rule || (rule.source === null && rule.senderKey === null && rule.category === null)) throw new ToolError('invalid', 'Rien à faire taire.');
      const muted = (['sender', 'category', 'source'] as const).filter((k) => (k === 'sender' ? rule.senderKey : rule[k]) !== null);
      return { rule_id: daily.addMuteRule(rule, 'agent'), muted };
    },
    async undo(out) {
      if (!dailyOf(deps).deleteRule(out.rule_id, 'agent')) throw new ToolError('undo_unavailable', 'Annulation impossible.');
    },
  };
}
