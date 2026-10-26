import { z } from 'zod';

/** Triggers (step 9): what starts something in Ifa, and what the owner binds to taps, hotkeys and events. */

/**
 * What started a turn. `text`, `voice`, `shortcut` come from the core (`agent.ask`); `schedule` (an automation, step
 * 6), `tap`, `hotkey` and `event` are set by the brain; `graph` is « Demander à Ifa » in the memory graph
 * (`agent.ask_about`: a fixed question, the element's label as untrusted data).
 */
export const triggerSchema = z.enum(['text', 'voice', 'shortcut', 'schedule', 'tap', 'hotkey', 'event', 'graph']);
export type Trigger = z.infer<typeof triggerSchema>;

export const builtinActionSchema = z.enum([
  'listen',
  'stop',
  'text_input',
  'panel_open',
  'dnd_toggle',
  'media_toggle',
  'media_next',
]);
export type BuiltinAction = z.infer<typeof builtinActionSchema>;

const builtin = z.object({
  kind: z.literal('builtin'),
  id: builtinActionSchema,
});
/** `text`: the owner's own words, typed in the settings window. */
export const triggerActionSchema = z.discriminatedUnion('kind', [
  builtin,
  z.object({
    kind: z.literal('instruction'),
    text: z.string().min(1).max(500),
  }),
]);
export type TriggerAction = z.infer<typeof triggerActionSchema>;

const ruleId = z.string().regex(/^[a-z0-9-]{1,32}$/);
/** `knock` (absent in bindings stored before step 12) or `clap`: claps come in twos, anywhere. */
export const tapKindSchema = z.enum(['knock', 'clap']);
export type TapKind = z.infer<typeof tapKindSchema>;
export const tapPatternSchema = z
  .object({
    count: z.union([z.literal(2), z.literal(3), z.literal(4)]),
    side: z.enum(['left', 'right', 'any']),
    kind: tapKindSchema.default('knock'),
  })
  .refine((p) => p.kind === 'knock' || (p.count === 2 && p.side === 'any'), { message: 'a clap gesture is two claps, anywhere' });
export type TapPattern = z.infer<typeof tapPatternSchema>;

export const MAX_TAP_BINDINGS = 8;
export const MAX_HOTKEY_BINDINGS = 12;

function configSchema<A extends z.ZodType>(action: A) {
  return z.object({
    taps: z.object({
      enabled: z.boolean(),
      sensitivity: z.number().min(0).max(1),
      sideAvailable: z.boolean(),
      bindings: z.array(z.object({ id: ruleId, pattern: tapPatternSchema, action })).max(MAX_TAP_BINDINGS),
    }),
    hotkeys: z
      .array(
        z.object({
          id: ruleId,
          accelerator: z.string().min(1).max(64),
          action,
        }),
      )
      .max(MAX_HOTKEY_BINDINGS),
  });
}

export const triggersConfigSchema = configSchema(triggerActionSchema);
export type TriggersConfig = z.infer<typeof triggersConfigSchema>;
export const tapBindingSchema = triggersConfigSchema.shape.taps.shape.bindings.element;
export type TapBinding = z.infer<typeof tapBindingSchema>;
export const hotkeyBindingSchema = triggersConfigSchema.shape.hotkeys.element;
export type HotkeyBinding = z.infer<typeof hotkeyBindingSchema>;

/** What the core sees (`triggers.config`): never an instruction's text (parsing strips it). */
export const triggersConfigCoreSchema = configSchema(
  z.discriminatedUnion('kind', [builtin, z.object({ kind: z.literal('instruction') })]),
);
export type TriggersConfigCore = z.infer<typeof triggersConfigCoreSchema>;

/** What an event automation waits for (step 9 events; `schedule` stays step 6's). */
export const eventConditionSchema = z.discriminatedUnion('kind', [
  z.object({
    kind: z.literal('notice'),
    source: z.string().regex(/^[a-z_]{1,32}$/),
    from: z.string().min(1).max(80).nullable(),
    importantOnly: z.boolean(),
  }),
  z.object({
    kind: z.literal('app_opened'),
    bundleId: z.string().min(1).max(255),
    /** The app's name as the owner said it, for the panel. */
    name: z.string().min(1).max(80).optional(),
  }),
  z.object({
    kind: z.literal('power'),
    state: z.enum(['wake', 'unlock', 'launch']),
  }),
  z.object({
    kind: z.literal('file_added'),
    folder: z.string().min(2).max(1024).startsWith('/'),
    /** Glob on the file name, e.g. `*.pdf`. */
    pattern: z.string().min(1).max(64).nullable(),
  }),
  z.object({
    kind: z.literal('calendar_soon'),
    minutesBefore: z.number().int().min(1).max(240),
    titleMatch: z.string().min(1).max(80).nullable(),
  }),
]);
export type EventCondition = z.infer<typeof eventConditionSchema>;

/** An automation has exactly one of `schedule` (step 6) and `on` (an event): refine for the `Automation` schema. */
export const exactlyOneAutomationTrigger = (a: { schedule?: unknown; on?: unknown }): boolean =>
  (a.schedule == null) !== (a.on == null);
