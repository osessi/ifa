import { z } from 'zod';
import { PROVIDER_BASE_URLS } from './providers.js';

/**
 * OpenRouter's public model list (`GET /models`, no key, nothing about the owner is sent), for the
 * settings' per-role picker. Only tool-capable models are kept: every role calls tools.
 */
export const OPENROUTER_MODELS_URL = `${PROVIDER_BASE_URLS.openrouter}/models`;
const TTL_MS = 24 * 3_600_000;
/** After a failure, the next ask tries again only after this delay (stale list kept meanwhile). */
const RETRY_MS = 60_000;
const TIMEOUT_MS = 10_000;
const MAX_MODELS = 2_000;
/** Largest answer read (today ~0.8 MB); a bigger body is refused before parsing. */
export const MAX_BODY_BYTES = 8_000_000;
/** Largest list handed to the UI, well under the 1 MiB RPC frame. */
const MAX_LIST_BYTES = 600_000;
/** C0/C1 controls and bidirectional formatting characters (they could disguise a name). */
const UNSAFE_CHARS = /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g;
/** Same limits as `models.custom` (id 200, label 100). */
const ID_RE = /^[A-Za-z0-9._:~/-]{1,200}$/;

export interface OpenRouterModel {
  id: string;
  label: string;
  vision: boolean;
  /** Dollars per million tokens; `null` when OpenRouter gives no fixed price (routers). */
  priceInPerM: number | null;
  priceOutPerM: number | null;
}

const price = z.string().or(z.number()).optional();
const priced = z.object({ prompt: price, completion: price }).passthrough();
const modelSchema = z
  .object({
    id: z.string(),
    name: z.string().optional(),
    pricing: priced
      .extend({
        // Time-of-day overrides (peak hours) carry `utc_days`; size tiers carry `min_prompt_tokens`.
        overrides: z.array(priced.extend({ utc_days: z.array(z.string()).optional(), min_prompt_tokens: z.number().optional() })).optional(),
      })
      .optional(),
    architecture: z.object({ input_modalities: z.array(z.string()).optional() }).passthrough().optional(),
    supported_parameters: z.array(z.string()).optional(),
  })
  .passthrough();

/** Per-token price string to dollars per million; negative or unreadable: `null`. */
function perM(v: string | number | undefined): number | null {
  const n = typeof v === 'number' ? v : Number(v);
  if (v === undefined || v === '' || !Number.isFinite(n) || n < 0) return null;
  return Math.round(n * 1e6 * 1e6) / 1e6;
}

/**
 * Highest of the base price and its peak-hour overrides (the catalog's convention: an upper
 * bound); size tiers (`min_prompt_tokens`) are left out, as for the catalog's entries.
 */
function topPrice(p: z.infer<typeof modelSchema>['pricing'], side: 'prompt' | 'completion'): number | null {
  const base = perM(p?.[side]);
  if (base === null) return null;
  const peaks = (p?.overrides ?? []).filter((o) => o.utc_days && o.min_prompt_tokens === undefined).map((o) => perM(o[side]));
  return Math.max(base, ...peaks.filter((x): x is number => x !== null));
}

/** OpenRouter's answer, reduced to tool-capable models; unreadable entries are skipped. */
export function parseOpenRouterModels(body: unknown): OpenRouterModel[] {
  const data = z.object({ data: z.array(z.unknown()) }).safeParse(body);
  if (!data.success) throw new Error('liste OpenRouter illisible');
  const out: OpenRouterModel[] = [];
  let bytes = 0;
  for (const raw of data.data.data) {
    const m = modelSchema.safeParse(raw);
    if (!m.success || !ID_RE.test(m.data.id)) continue;
    if (!m.data.supported_parameters?.includes('tools')) continue;
    const label = (m.data.name ?? '').replace(UNSAFE_CHARS, '').trim().slice(0, 100).trim() || m.data.id.slice(0, 100);
    const model: OpenRouterModel = {
      id: m.data.id,
      label,
      vision: m.data.architecture?.input_modalities?.includes('image') ?? false,
      priceInPerM: topPrice(m.data.pricing, 'prompt'),
      priceOutPerM: topPrice(m.data.pricing, 'completion'),
    };
    bytes += JSON.stringify(model).length;
    if (bytes > MAX_LIST_BYTES) break;
    out.push(model);
    if (out.length >= MAX_MODELS) break;
  }
  return out;
}

/** The list, fetched at most once a day and shared by concurrent asks. */
export class OpenRouterCatalog {
  private cache: { at: number; models: OpenRouterModel[] } | null = null;
  private failedAt = -Infinity;
  private pending: Promise<OpenRouterModel[]> | null = null;

  constructor(
    private readonly fetchImpl: typeof fetch = (...args) => globalThis.fetch(...args),
    private readonly now: () => number = Date.now,
  ) {}

  async list(): Promise<OpenRouterModel[]> {
    const t = this.now();
    if (this.cache && t - this.cache.at < TTL_MS) return this.cache.models;
    if (this.cache && t - this.failedAt < RETRY_MS) return this.cache.models;
    this.pending ??= this.load().finally(() => (this.pending = null));
    return this.pending;
  }

  private async load(): Promise<OpenRouterModel[]> {
    try {
      const res = await this.fetchImpl(OPENROUTER_MODELS_URL, {
        headers: { accept: 'application/json' },
        credentials: 'omit',
        redirect: 'error',
        signal: AbortSignal.timeout(TIMEOUT_MS),
      });
      if (!res.ok) throw new Error(`OpenRouter ${res.status}`);
      const models = parseOpenRouterModels(JSON.parse(await readCapped(res, MAX_BODY_BYTES)));
      this.cache = { at: this.now(), models };
      return models;
    } catch (e) {
      this.failedAt = this.now();
      if (this.cache) return this.cache.models;
      throw e;
    }
  }
}

/** Body as text, refused once it passes `max` bytes (declared or received). */
async function readCapped(res: Response, max: number): Promise<string> {
  if (Number(res.headers.get('content-length') ?? 0) > max) throw new Error('liste OpenRouter trop grande');
  if (!res.body) return '';
  const reader = res.body.getReader();
  const chunks: Uint8Array[] = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > max) {
      await reader.cancel();
      throw new Error('liste OpenRouter trop grande');
    }
    chunks.push(value);
  }
  return Buffer.concat(chunks).toString('utf8');
}
