import { z } from 'zod';
import { catalogApp, type Start } from '../tasks/catalog.js';
import { ToolError, type ToolDeps, type ToolSpec } from '../tools/types.js';
import { runScreenTask, screenLook, SCREEN_TASK_TIMEOUT_MS, type ScreenDeps, type ScreenTaskResult } from './loop.js';
import { COMPUTER_USE_DESCRIPTION_FR, SCREEN_LOOK_DESCRIPTION_FR } from './prompts.fr.js';

/** What the registry adds to the tool deps for the screen tools. */
export type ScreenToolDeps = Omit<ScreenDeps, 'core' | 'settings' | 'appsOpen' | 'toolNames' | 'now'>;

/** Errors that mean the task never started: given to the model as `{error, message}`. */
const START_ERRORS = new Set(['no_vision_model', 'no_screen_permission', 'bad_key']);

const useInput = z.object({
  goal: z.string().trim().min(1).max(500).describe('Le but à atteindre à l’écran, précis.'),
  app: z.string().trim().min(1).max(64).optional().describe('Application à utiliser (facultatif).'),
  query: z.string().trim().min(1).max(200).optional().describe('Ce qu’il faut rechercher dans l’application (facultatif).'),
  url: z
    .string()
    .min(1)
    .max(2048)
    .refine((u) => URL.canParse(u) && new URL(u).protocol === 'https:', 'https uniquement')
    .optional()
    .describe('Adresse https à ouvrir d’abord, donnée par l’utilisateur (facultatif).'),
});

export function computerUseTool(deps: ScreenDeps): ToolSpec<z.infer<typeof useInput>, ScreenTaskResult> {
  return {
    name: 'computer_use',
    description: COMPUTER_USE_DESCRIPTION_FR,
    // Every screen action goes through Legba inside the task (screenGate), one by one.
    risk: 'read',
    sideEffects: true,
    output: 'untrusted',
    source: 'screen',
    input: useInput,
    timeoutMs: SCREEN_TASK_TIMEOUT_MS + 10_000,
    // A tainted turn confirms this call: the owner sees the address the model filled in.
    summarize: (i) => `Contrôler l’écran : ${i.goal}${i.url ? ` (adresse : ${i.url})` : ''}`,
    async run(i, ctx) {
      // Trusted start: the owner's address, else the catalog app's bare start page (searches are typed on screen).
      const start: Start | undefined = i.url ? { kind: 'url', url: i.url } : i.app ? catalogApp(i.app)?.start() : undefined;
      const goal = [i.goal, i.app && `(application : ${i.app})`, i.query && `(à rechercher : ${i.query})`].filter(Boolean).join(' ');
      // An unknown trigger is not the user's: fail closed (the first action confirms).
      const result = await runScreenTask(
        { turnId: ctx.turnId, goal, trigger: ctx.trigger ?? 'event', signal: ctx.signal, localOnly: ctx.localOnly ?? false, ...(start ? { start } : {}) },
        deps,
      );
      if (result.error && START_ERRORS.has(result.error)) throw new ToolError(result.error, result.summary);
      return result;
    },
  };
}

const lookInput = z.object({ question: z.string().trim().min(1).max(300).describe('La question sur ce que montre l’écran.') });

export function screenLookTool(deps: ScreenDeps): ToolSpec<z.infer<typeof lookInput>, { answer: string; sourceOverride?: string; localOnly?: true }> {
  return {
    name: 'screen_look',
    description: SCREEN_LOOK_DESCRIPTION_FR,
    risk: 'read',
    sideEffects: false,
    output: 'untrusted',
    source: 'screen',
    input: lookInput,
    timeoutMs: 60_000,
    summarize: () => 'Regarder l’écran',
    async run(i, ctx) {
      const result = await screenLook({ turnId: ctx.turnId, question: i.question, signal: ctx.signal, localOnly: ctx.localOnly ?? false }, deps);
      if ('error' in result) throw new ToolError(result.error, result.message);
      return result;
    },
  };
}

/** Both screen tools over the registry's deps; `toolNames` is read lazily (registry built after). */
export function screenTools(base: ToolDeps, screen: ScreenToolDeps, appsOpen: ScreenDeps['appsOpen'], toolNames: () => string[]): ToolSpec<any, any>[] {
  const deps: ScreenDeps = { ...screen, core: base.core, settings: base.settings, appsOpen, toolNames, now: base.now };
  return [computerUseTool(deps), screenLookTool(deps)];
}
