import { z } from 'zod';
import { screenActionSchema, type ScreenRisk } from '@ifa/protocol';
import type { ToolDef } from '../models/types.js';
import { SCREEN_STEP_DESCRIPTION_FR } from './prompts.fr.js';

export const SCREEN_STEP_TOOL = 'screen_step';

/** Intents the model declares; they raise the core's risk (`intentRisk`), never lower it. */
export const INTENTS = ['navigate', 'input', 'submit', 'send', 'buy', 'delete'] as const;
export type Intent = (typeof INTENTS)[number];

export function intentRisk(intent: Intent): ScreenRisk {
  switch (intent) {
    case 'submit':
    case 'send':
    case 'delete':
      return 'consequential';
    case 'buy':
      return 'financial';
    default:
      return intent;
  }
}

const element = z.number().int().nonnegative();
/** Steps beyond a raw screen action: app opening, stored login, code typed by the owner, end. */
const stepAction = z.discriminatedUnion('kind', [
  ...screenActionSchema.options,
  z.object({ kind: z.literal('open_app'), name: z.string().trim().min(1).max(64) }).strict(),
  z
    .object({
      kind: z.literal('use_credential'),
      passwordElement: element,
      usernameElement: element.optional(),
      account: z.string().min(1).max(254),
    })
    .strict(),
  z.object({ kind: z.literal('ask_user_fill'), element, prompt: z.string().min(1).max(120) }).strict(),
  z.object({ kind: z.literal('done'), summary: z.string().min(1).max(1000) }).strict(),
  z.object({ kind: z.literal('fail'), reason: z.string().min(1).max(500) }).strict(),
]);

export const screenStepSchema = z
  .object({
    thought: z.string().max(300),
    intent: z.enum(INTENTS),
    action: stepAction,
  })
  .strict();
export type ScreenStep = z.infer<typeof screenStepSchema>;

const { $schema: _ignored, ...parameters } = z.toJSONSchema(screenStepSchema, { io: 'input' }) as Record<string, unknown>;

/** The only tool offered to the vision model (fixed: same bytes every step, for the cache). */
export const SCREEN_STEP_DEF: ToolDef = {
  name: SCREEN_STEP_TOOL,
  description: SCREEN_STEP_DESCRIPTION_FR,
  parameters: parameters as ToolDef['parameters'],
};
