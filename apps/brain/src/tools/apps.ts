import { z } from 'zod';
import type { ToolDeps, ToolSpec } from './types.js';

const input = z.object({ name: z.string().trim().min(1).max(64).describe("Nom de l'application, ex. « Notes ».") });
type Input = z.infer<typeof input>;

export function appsOpenTool(deps: ToolDeps): ToolSpec<Input, { opened: true }> {
  return {
    name: 'apps_open',
    description: 'Ouvre une application installée par son nom.',
    risk: 'read',
    sideEffects: true,
    output: 'trusted',
    input,
    // Legba résout le nom en identifiant de bundle (apps.resolve) et le compare à la liste
    // d'applications interdites ; le cœur revérifie le bundle qu'il lance.
    targets: (i) => ({ apps: [i.name] }),
    summarize: (i) => `Ouvrir ${i.name}`,
    async run(i: Input) {
      await deps.core.request('system.open', { target: { kind: 'app', name: i.name } });
      return { opened: true };
    },
  };
}
