import type { methods } from '@ifa/protocol';
import type { z } from 'zod';
import { AGENT_ERRORS_FR, TOOL_REFUSALS_FR } from '../agent/prompts.fr.js';
import { modelOnline } from '../agent/router.js';
import { UNTRUSTED_RULES_FR } from '../legba/untrusted.js';
import type { ScreenObservation } from '../legba/screen.js';
import { log } from '../log.js';
import { modelInfo, readCustomModels } from '../models/custom.js';
import { readRolesConfig, visionCapable } from '../models/roles.js';
import type { CompleteResult, ModelClient, ModelInfo } from '../models/types.js';
import { sourcesOfObservation } from '../tasks/catalog.js';
import type { PolicyOf } from '../tasks/policy.js';
import type { SettingsReader } from '../tools/types.js';
import { perceiveImage } from './perceive.js';
import { SCREEN_FR, SCREEN_LOOK_PROMPT_FR, SCREEN_RESULT_FR } from './prompts.fr.js';
import { SCREEN_MAX_OUTPUT_TOKENS, SCREEN_MODEL_TIMEOUT_MS } from './loop.js';

export type AskImageParams = z.infer<(typeof methods)['screen.ask_image']['params']>;
export type AskImageResult = z.infer<(typeof methods)['screen.ask_image']['result']>;

export interface AskImageDeps {
  settings: SettingsReader;
  policyOf: PolicyOf;
  client: (info: ModelInfo) => Promise<ModelClient>;
  /** The day's spending cap is reached (online models only). */
  capReached: () => boolean;
  record: (info: ModelInfo, res: CompleteResult) => void;
  timeoutMs?: number;
}

const SYSTEM = `${SCREEN_LOOK_PROMPT_FR}\n\n${UNTRUSTED_RULES_FR}`;

/**
 * « Demander à Ifa » about a zone the owner captured: the same admission as « Fa, regarde ça »
 * (a refused source stops it before any model sees it; the core's local-only tag or any source
 * not `online` keeps it on an on-device vision model), then one vision call without tools.
 */
export async function askImage(p: AskImageParams, deps: AskImageDeps): Promise<AskImageResult> {
  const obs = { app: p.app, url: null, windowTitle: null, source: p.source } as unknown as ScreenObservation;
  const policies = sourcesOfObservation(obs).map(deps.policyOf);
  if (policies.includes('refuse')) return { error: 'source_refused', message: TOOL_REFUSALS_FR.source_refused };
  const localOnly = p.localOnly || policies.some((x) => x !== 'online');
  const choice = readRolesConfig(deps.settings).vision;
  const info = choice ? modelInfo(choice, readCustomModels(deps.settings)) : null;
  if (!info || !visionCapable(info)) return { error: 'no_vision_model', message: AGENT_ERRORS_FR.no_vision_model };
  const online = modelOnline(info, deps.settings);
  if (localOnly && online) return { error: 'screen_refused', message: SCREEN_FR.local_only_refused };
  if (online && deps.capReached()) return { error: 'cap_reached', message: AGENT_ERRORS_FR.cap_reached };
  try {
    const client = await deps.client(info);
    const res = await client.complete({
      system: SYSTEM,
      messages: [{ role: 'user', content: perceiveImage(p.question, p.app, p.image) }],
      tools: [],
      signal: AbortSignal.timeout(deps.timeoutMs ?? SCREEN_MODEL_TIMEOUT_MS),
      maxOutputTokens: SCREEN_MAX_OUTPUT_TOKENS,
    });
    deps.record(info, res);
    return { answer: res.text };
  } catch (e) {
    log.warn('zone question failed:', e instanceof Error ? e.name : 'error');
    return { error: 'model_failed', message: SCREEN_RESULT_FR.model_failed };
  }
}
