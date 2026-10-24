import type { DictationMode, DictationPolishParams } from '@ifa/protocol';
import type { Db } from '../db/open.js';
import type { TriageModel } from '../daily/models.js';
import { sourcePolicy } from '../legba/sources.js';
import { wrapUntrusted } from '../legba/untrusted.js';
import { log } from '../log.js';
import type { ModelProvider } from '../models/types.js';
import { recordUsage } from '../models/usage.js';
import type { SettingsReader } from '../tools/types.js';
import { POLISH_SYSTEM_FR, promptHeadings } from './prompts.fr.js';

// Dictation clean-up: one tool-less call whose answer is only pasted by the core. The dictated text
// is never stored (no message, episode or audit row), never logged; usage rows carry counts only.

export const DICTATION_SOURCE = 'dictation';
/** Time the model gets: an online clean-up must feel instant; a local model, a prompt or a translation get more. */
export const POLISH_BUDGET_MS = { quick: 2_000, slow: 5_500 } as const;

export interface PolishDeps {
  db: Db;
  settings: SettingsReader;
  /** `AgentService.triageModel`: the local model when `localOnly`, else the owner's `general` role (key set) or local. */
  pick: (o: { localOnly: boolean }) => Promise<TriageModel | null>;
  now: () => number;
  /** Tests: overrides `POLISH_BUDGET_MS`. */
  budgetMs?: number;
}

export interface PolishResult {
  text: string;
  /** The input came back as is (refused source, no model, late, implausible). */
  fallback: boolean;
}

/** French name of a language code (« anglais »), the code itself when unknown. */
export function languageName(code: string): string {
  try {
    return new Intl.DisplayNames(['fr'], { type: 'language' }).of(code) ?? code;
  } catch {
    return code;
  }
}

function system(p: DictationPolishParams): string {
  if (p.mode === 'prompt') return POLISH_SYSTEM_FR.prompt(promptHeadings(p.lang));
  if (p.mode === 'translate') return POLISH_SYSTEM_FR.translate(languageName(p.targetLang ?? 'en'));
  return POLISH_SYSTEM_FR[p.style];
}

/** The answer without what models wrap text in: code fences, quotes. */
export function unwrap(text: string): string {
  let t = text.trim();
  const fence = /^```[a-z]*\n([\s\S]*?)\n?```$/i.exec(t);
  if (fence) t = fence[1]!.trim();
  const quoted = /^(["«“])([\s\S]*)(["»”])$/.exec(t);
  if (quoted) t = quoted[2]!.trim();
  return t;
}

const LINKS = /\b(?:https?:\/\/|www\.)\S+|[\w.+-]+@[\w-]+\.[\w.]+/gi;
const PREAMBLE = /^(voici|voilà|bien sûr|certainement|d['’]accord|here is|here's|sure|certainly)\b/i;
const heading = (line: string) =>
  line
    .replace(/^[#>*\s-]+|[*:\s]+$/g, '')
    .trim()
    .toLowerCase();

/**
 * The rewrite says what was dictated and nothing more: no tag of ours, no link or address that was not
 * dictated, no « Voici… » preamble, a length near the input's (a self-correction may cut a lot), and in
 * prompt mode the four headings.
 */
export function plausible(cleaned: string, raw: string, mode: DictationMode, lang: string): boolean {
  if (!cleaned.trim() || cleaned.includes('ifa:donnees-externes')) return false;
  const rawLower = raw.toLowerCase();
  if ((cleaned.match(LINKS) ?? []).some((l) => !rawLower.includes(l.toLowerCase()))) return false;
  const first = PREAMBLE.exec(cleaned.trim());
  if (first && !rawLower.trim().startsWith(first[1]!.toLowerCase())) return false;
  const ratio = cleaned.length / raw.length;
  const slack = 40 / raw.length;
  if (mode === 'prompt') {
    const lines = new Set(cleaned.split('\n').map(heading));
    return ratio <= 4 + slack * 5 && promptHeadings(lang).every((h) => lines.has(h.toLowerCase()));
  }
  const [low, high] = mode === 'translate' ? [0.3, 3] : [0.3, 2];
  return ratio >= low && ratio <= high + slack;
}

/** `dictation.polish`. Never throws: anything wrong gives the input back. */
export async function polishDictation(p: DictationPolishParams, deps: PolishDeps): Promise<PolishResult> {
  const fallback: PolishResult = { text: p.text, fallback: true };
  const policy = sourcePolicy(deps.settings, DICTATION_SOURCE);
  if (policy === 'refuse' || (p.mode === 'translate' && !p.targetLang)) return fallback;
  let model: TriageModel | null;
  try {
    model = await deps.pick({ localOnly: policy === 'local' });
  } catch (e) {
    log.warn('dictation clean-up: no model:', e instanceof Error ? e.name : 'error');
    return fallback;
  }
  if (!model) return fallback;
  const onMachine = model.info === null || model.client.kind === 'local';
  const budget = deps.budgetMs ?? (p.mode === 'polish' && !onMachine ? POLISH_BUDGET_MS.quick : POLISH_BUDGET_MS.slow);
  const content = wrapUntrusted({ source: DICTATION_SOURCE, content: p.text }).text;
  const maxOutputTokens = Math.min(8_000, Math.ceil(p.text.length / (p.mode === 'polish' ? 2 : 1)) + 200);
  try {
    const res = await model.client.complete({
      system: system(p),
      messages: [{ role: 'user', content }],
      tools: [],
      signal: AbortSignal.timeout(budget),
      maxOutputTokens,
    });
    try {
      recordUsage(deps.db, {
        ts: deps.now(),
        turnId: DICTATION_SOURCE,
        role: model.role,
        provider: (model.info?.provider ?? 'local') as ModelProvider,
        model: model.client.modelId,
        ...(model.info?.baseUrl ? { baseUrl: model.info.baseUrl } : {}),
        inputTokens: res.usage.inputTokens,
        outputTokens: res.usage.outputTokens,
      });
    } catch (e) {
      log.warn('dictation usage not recorded:', e instanceof Error ? e.name : 'error');
    }
    if (res.finish !== 'stop' || res.toolCalls.length > 0) return fallback;
    const cleaned = unwrap(res.text);
    return plausible(cleaned, p.text, p.mode, p.lang) ? { text: cleaned, fallback: false } : fallback;
  } catch (e) {
    // Never the message (it may quote the provider or the text).
    log.warn('dictation clean-up failed:', e instanceof Error ? e.name : 'error');
    return fallback;
  }
}
