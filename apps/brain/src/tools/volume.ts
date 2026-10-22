import { z } from 'zod';
import { ToolError, type ToolDeps, type ToolSpec } from './types.js';
import { currentOs, VOCAB_FR } from '../platform.js';
/** Words for this machine (tool descriptions stay fixed for the process). */
const V = VOCAB_FR[currentOs()];

const input = z.object({
  action: z.enum(['get', 'set', 'up', 'down', 'mute', 'unmute']),
  level: z.number().int().min(0).max(100).optional().describe("Niveau 0 à 100, pour l'action 'set'."),
});
type Input = z.infer<typeof input>;

const LABELS: Record<Input['action'], string> = {
  get: 'Lire le volume',
  set: 'Régler le volume',
  up: 'Monter le volume',
  down: 'Baisser le volume',
  mute: 'Couper le son',
  unmute: 'Rétablir le son',
};

export function volumeTool(deps: ToolDeps): ToolSpec<Input, { level: number; muted: boolean }> {
  return {
    name: 'system_volume',
    description: `Lit ou règle le volume de sortie ${V.ofTheComputer} : get, set (avec level), up, down, mute, unmute.`,
    risk: 'read',
    sideEffects: true,
    output: 'trusted',
    input,
    summarize: (i) => (i.action === 'set' && i.level !== undefined ? `${LABELS.set} à ${i.level} %` : LABELS[i.action]),
    async run(i: Input) {
      if (i.action === 'set' && i.level === undefined) throw new ToolError('level_required', 'Quel niveau, de 0 à 100 ?');
      return deps.core.request('system.volume', {
        action: i.action,
        ...(i.action === 'set' ? { level: i.level } : {}),
      });
    },
  };
}
