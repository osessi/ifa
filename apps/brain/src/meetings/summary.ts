import { z } from 'zod';
import type { Db } from '../db/open.js';
import type { TriageModel } from '../daily/models.js';
import { wrapUntrusted } from '../legba/untrusted.js';
import { log } from '../log.js';
import type { ModelProvider } from '../models/types.js';
import { recordUsage } from '../models/usage.js';
import { SUMMARY_PROMPT_FR } from './prompts.fr.js';

// Summary, decisions and action items of a meeting: one tool-less call whose answer is a closed JSON schema. The
// transcript is untrusted; the worst it can do is word its own notes badly.

/** Transcript characters sent to the model (local models have small contexts); the rest is cut. */
export const SUMMARY_INPUT_MAX = 48_000;
const TIMEOUT_MS = 120_000;
const MAX_OUTPUT_TOKENS = 1500;

export const summaryAnswerSchema = z
  .object({
    summary: z.string().max(2000),
    decisions: z.array(z.string().max(300)).max(20),
    tasks: z
      .array(
        z
          .object({
            title: z.string().min(1).max(200),
            owner: z.string().max(80).optional(),
            due: z
              .string()
              .regex(/^\d{4}-\d{2}-\d{2}$/)
              .optional(),
          })
          .strict(),
      )
      .max(30),
  })
  .strict();
export type SummaryAnswer = z.infer<typeof summaryAnswerSchema>;

export interface SummaryDeps {
  db: Db;
  /** `pickTriageModel` bound to its deps: a local-only meeting gets an on-device model or none. */
  pick: (o: { localOnly: boolean }) => Promise<TriageModel | null>;
  now: () => number;
  signal?: AbortSignal;
}

/** The outermost `{…}` of the answer (models wrap JSON in fences); undefined if none parses. */
function parseJson(text: string): unknown {
  const from = text.indexOf('{');
  const to = text.lastIndexOf('}');
  if (from < 0 || to < from) return undefined;
  try {
    return JSON.parse(text.slice(from, to + 1));
  } catch {
    return undefined;
  }
}

/**
 * `transcript`: « Nom : texte » lines. Null when no model may read it, the call fails or the answer is not exactly
 * the schema (an extra field included).
 */
export async function summarize(transcript: string, localOnly: boolean, meetingId: string, deps: SummaryDeps): Promise<SummaryAnswer | null> {
  const model = await deps.pick({ localOnly });
  if (!model) return null;
  const content = wrapUntrusted({
    source: 'meeting',
    content: transcript.slice(0, SUMMARY_INPUT_MAX),
  }).text;
  const signal = AbortSignal.any([AbortSignal.timeout(TIMEOUT_MS), ...(deps.signal ? [deps.signal] : [])]);
  let text: string;
  try {
    const res = await model.client.complete({
      system: SUMMARY_PROMPT_FR,
      messages: [{ role: 'user', content }],
      tools: [],
      signal,
      maxOutputTokens: MAX_OUTPUT_TOKENS,
    });
    text = res.text;
    try {
      recordUsage(deps.db, {
        ts: deps.now(),
        turnId: `meeting:${meetingId}`,
        role: model.role,
        provider: (model.info?.provider ?? 'local') as ModelProvider,
        model: model.client.modelId,
        ...(model.info?.baseUrl ? { baseUrl: model.info.baseUrl } : {}),
        inputTokens: res.usage.inputTokens,
        outputTokens: res.usage.outputTokens,
      });
    } catch (e) {
      log.warn('meeting summary usage not recorded:', e instanceof Error ? e.name : 'error');
    }
  } catch (e) {
    // Never the message (it may come from the provider).
    log.warn('meeting summary call failed:', e instanceof Error ? e.name : 'error');
    return null;
  }
  const parsed = summaryAnswerSchema.safeParse(parseJson(text));
  if (!parsed.success) log.warn('meeting summary answer refused (not the schema)');
  return parsed.success ? parsed.data : null;
}
