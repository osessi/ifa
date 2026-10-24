import { z } from 'zod';

/** Longest dictated text sent for a clean-up (ten minutes of speech is far less). */
export const DICTATION_TEXT_MAX = 20_000;

/** A language code: `fr`, `en`, `pt-BR`, `yue`. */
export const dictationLangSchema = z.string().regex(/^[a-z]{2,3}(-[A-Z]{2})?$/);

/** How the brain rewrites a dictation: clean it up, turn it into a structured prompt, or translate it. */
export const dictationModeSchema = z.enum(['polish', 'prompt', 'translate']);
export type DictationMode = z.infer<typeof dictationModeSchema>;

/** The app's style; « tel quel » never reaches the brain. */
export const dictationStyleSchema = z.enum(['natural', 'polished']);
export type DictationStyle = z.infer<typeof dictationStyleSchema>;

export const dictationPolishParamsSchema = z
  .object({
    text: z.string().min(1).max(DICTATION_TEXT_MAX),
    /** The spoken language, `auto` when the recogniser detects it. */
    lang: z.union([dictationLangSchema, z.literal('auto')]),
    /** Bundle id or exe name of the app dictated into (its style was already applied). */
    app: z.string().max(255).nullable(),
    style: dictationStyleSchema,
    mode: dictationModeSchema,
    /** Required by `translate`. */
    targetLang: dictationLangSchema.optional(),
  })
  .strict();
export type DictationPolishParams = z.infer<typeof dictationPolishParamsSchema>;
