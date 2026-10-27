import { describe, expect, it, vi } from 'vitest';
import { OPENROUTER_MODELS_URL, OpenRouterCatalog, parseOpenRouterModels } from '../src/models/openrouter.js';

const BODY = {
  data: [
    {
      id: 'vendor/fast-1',
      name: 'Vendor: Fast 1',
      pricing: {
        prompt: '0.00000015',
        completion: '0.0000006',
        overrides: [
          { utc_days: ['monday'], utc_start: 100, utc_end: 400, prompt: '0.0000003', completion: '0.0000012' },
          { min_prompt_tokens: 100000, prompt: '0.000005', completion: '0.00005' },
        ],
      },
      architecture: { input_modalities: ['text', 'image'] },
      supported_parameters: ['tools', 'temperature'],
    },
    { id: 'vendor/no-tools', name: 'No tools', pricing: { prompt: '0', completion: '0' }, supported_parameters: ['temperature'] },
    { id: 'openrouter/auto', name: 'Auto', pricing: { prompt: '-1', completion: '-1' }, supported_parameters: ['tools'] },
    { id: 'bad id with spaces', supported_parameters: ['tools'] },
    { nope: true },
  ],
};

describe('OpenRouter catalogue', () => {
  it('keeps tool-capable models with vision flag and upper-bound prices', () => {
    expect(parseOpenRouterModels(BODY)).toEqual([
      { id: 'vendor/fast-1', label: 'Vendor: Fast 1', vision: true, priceInPerM: 0.3, priceOutPerM: 1.2 },
      { id: 'openrouter/auto', label: 'Auto', vision: false, priceInPerM: null, priceOutPerM: null },
    ]);
    expect(() => parseOpenRouterModels({ models: [] })).toThrow();
  });

  it('fetches once a day, without credentials, and keeps a stale list on failure', async () => {
    let t = 0;
    const fetchImpl = vi.fn(async (_url: string | URL | Request, _init?: RequestInit) => new Response(JSON.stringify(BODY), { status: 200 }));
    const cat = new OpenRouterCatalog(fetchImpl as unknown as typeof fetch, () => t);
    const [a, b] = await Promise.all([cat.list(), cat.list()]);
    expect(a).toBe(b);
    expect(fetchImpl).toHaveBeenCalledTimes(1);
    const [url, init] = fetchImpl.mock.calls[0]!;
    expect(url).toBe(OPENROUTER_MODELS_URL);
    expect(init?.credentials).toBe('omit');
    expect(JSON.stringify(init?.headers)).not.toMatch(/authorization/i);
    t = 25 * 3_600_000;
    fetchImpl.mockRejectedValueOnce(new Error('offline'));
    expect(await cat.list()).toBe(a);
    // Within the retry delay, no new request.
    await cat.list();
    expect(fetchImpl).toHaveBeenCalledTimes(2);
  });

  it('fails when nothing was ever fetched', async () => {
    const cat = new OpenRouterCatalog((async () => new Response('', { status: 503 })) as typeof fetch);
    await expect(cat.list()).rejects.toThrow();
  });
});
