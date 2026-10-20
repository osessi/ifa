import { z } from 'zod';

const noParams = z.object({}).strict().optional();

/**
 * Longest `voice.utterance` text the brain accepts. The core already caps every transcript
 * (after the wake word, push-to-talk and follow-up alike) at 400 characters
 * (`MAX_COMMAND_CHARS` in `crates/ifa-voice/src/wake.rs`); this bound only rejects malformed input.
 */
export const MAX_UTTERANCE_CHARS = 4000;
/** Longest text the brain may ask the core to speak. */
export const MAX_REPLY_CHARS = 8000;

export const methods = {
  'system.ping': {
    params: noParams,
    result: z.object({ pong: z.literal(true), version: z.string() }),
  },
  'brain.init': {
    params: z.object({
      dbPath: z.string().min(1),
      dbKeyHex: z.string().regex(/^[0-9a-fA-F]{64}$/, 'expected 64 hex characters'),
    }),
    result: z.object({ ok: z.literal(true) }),
  },
  'settings.get': {
    params: z.object({ key: z.string() }),
    result: z.object({ value: z.unknown().nullable() }),
  },
  'settings.set': {
    params: z.object({ key: z.string(), value: z.unknown() }),
    result: z.object({ ok: z.literal(true) }),
  },
  'audit.verify': {
    params: noParams,
    result: z.object({ ok: z.boolean(), brokenAt: z.number().int().nullable() }),
  },
  /**
   * Notification core -> brain: a command spoken by the owner (wake word removed).
   * `at` is the Unix time in milliseconds. The brain answers with the `voice.reply` notification.
   */
  'voice.utterance': {
    params: z
      .object({
        text: z.string().max(MAX_UTTERANCE_CHARS),
        lang: z.string().min(1).max(16),
        at: z.number().int().nonnegative(),
      })
      .strict(),
    result: z.null(),
  },
} as const;

/** Notifications brain -> core. */
export const notifications = {
  /** Text the core speaks aloud. */
  'voice.reply': {
    params: z.object({ text: z.string().max(MAX_REPLY_CHARS) }).strict(),
  },
} as const;

export type NotificationName = keyof typeof notifications;

export type MethodName = keyof typeof methods;
