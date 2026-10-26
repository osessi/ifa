import { z } from 'zod';
import { graphNodeIdSchema } from '@ifa/protocol';
import { resolveWhen } from '../memory/dates.js';
import { recall } from '../memory/recall.js';
import { zoneOf } from './screenTime.js';
import type { ToolDeps, ToolMemory, ToolSpec } from './types.js';

const OPEN_FR = 'J’ouvre votre mémoire.';
/** The core may wait on Touch ID (up to 60 s): longer than the default request timeout, within the tool's. */
const SHOW_TIMEOUT_MS = 70_000;
const CLOSED_FR = 'Votre mémoire reste fermée.';

const input = z
  .object({
    about: z.string().trim().min(1).max(100).optional().describe('Une personne ou un sujet à montrer, ex. « Awa ».'),
    when: z.string().trim().min(1).max(100).optional().describe('Une période à montrer, ex. « il y a deux jours », « mardi ».'),
  })
  .refine((i) => i.about === undefined || i.when === undefined, { message: 'about ou when, pas les deux' });
type Input = z.infer<typeof input>;

interface Output {
  opened: boolean;
  focused: boolean;
  reason: 'locked' | 'cancelled' | 'unavailable' | null;
  /** Fixed sentence for the bubble; never memory text. */
  message: string;
}

/** Opens the 3D memory graph (Touch ID on the core side). Local lookups only; the model never sees a name or text. */
export function memoryGraphTool(deps: ToolDeps, memory: ToolMemory): ToolSpec<Input, Output> {
  /** Graph node id of the best local match: an entity first, else an episode. No model call, no access counted. */
  async function focusOf(about: string): Promise<string | null> {
    const rdeps = { db: memory.db, index: memory.index, embedder: memory.embedder(), now: deps.now(), timeZone: zoneOf(deps) };
    for (const kind of ['entity', 'episode'] as const) {
      const [hit] = (await recall({ query: about, kinds: [kind], limit: 1 }, rdeps)).hits;
      const id = hit && `${hit.kind}:${hit.id}`;
      if (id && graphNodeIdSchema.safeParse(id).success) return id;
    }
    return null;
  }

  return {
    name: 'memory_open_graph',
    description:
      'Ouvre le graphe de la mémoire d’Ifa à l’écran, centrée sur une personne ou un sujet (about) ou sur une période (when). ' +
      'Ne rend jamais le contenu de la mémoire.',
    risk: 'read',
    sideEffects: false,
    output: 'trusted',
    redactArgs: true,
    // Touch ID can keep the core waiting up to 60 s.
    timeoutMs: 75_000,
    input,
    summarize: () => OPEN_FR,
    async run(i: Input) {
      const focus = i.about ? await focusOf(i.about) : null;
      const when = i.when ? resolveWhen(i.when, deps.now(), zoneOf(deps)) : null;
      const res = await deps.core.request(
        'ui.show_memory',
        {
          view: 'graph',
          ...(focus ? { focus } : {}),
          ...(when ? { range: { from: when.from, to: when.to } } : {}),
        },
        { timeoutMs: SHOW_TIMEOUT_MS },
      );
      return {
        opened: res.opened,
        focused: res.opened && (focus !== null || when !== null),
        reason: res.reason,
        message: res.opened ? OPEN_FR : CLOSED_FR,
      };
    },
  };
}
