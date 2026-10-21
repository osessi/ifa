import { z } from 'zod';
import { TOOL_REFUSALS_FR } from '../agent/prompts.fr.js';
import { ownerAbsent } from '../legba/gate.js';
import { unattendedReadVerdict } from '../legba/screen.js';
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
    // Fixed label: the goal is model-written and may carry screen text into memory.
    summarize: () => 'Contrôler l’écran',
    async run(i, ctx) {
      // An unknown trigger is not the user's: fail closed (the first action confirms).
      const goal = i.app ? `${i.goal} (application : ${i.app})` : i.goal;
      const result = await runScreenTask(
        {
          turnId: ctx.turnId,
          goal,
          trigger: ctx.trigger ?? 'event',
          signal: ctx.signal,
          localOnly: ctx.taint.localOnly,
          conversationId: ctx.conversationId,
        },
        deps,
      );
      if (result.error && START_ERRORS.has(result.error)) throw new ToolError(result.error, result.summary);
      // An action needed the owner on a turn they did not start: the turn records it as waiting for them.
      if (result.error === 'owner_absent') throw new ToolError('owner_absent', TOOL_REFUSALS_FR.owner_absent);
      return result;
    },
  };
}

const lookInput = z.object({ question: z.string().trim().min(1).max(300).describe('La question sur ce que montre l’écran.') });

export function screenLookTool(deps: ScreenDeps): ToolSpec<z.infer<typeof lookInput>, { answer: string; sourceOverride?: string }> {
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
      // A read-only read on a turn no owner started: only when the owner is away from an unlocked Mac.
      if (ownerAbsent(ctx.trigger ?? 'event') && unattendedReadVerdict((await deps.presence?.()) ?? null) !== 'run') {
        throw new ToolError('owner_absent', TOOL_REFUSALS_FR.owner_absent);
      }
      const result = await screenLook({ turnId: ctx.turnId, question: i.question, signal: ctx.signal, localOnly: ctx.taint.localOnly }, deps);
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
