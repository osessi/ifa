import { createAnthropic } from '@ai-sdk/anthropic';
import { createDeepSeek } from '@ai-sdk/deepseek';
import { createGoogleGenerativeAI } from '@ai-sdk/google';
import { createMistral } from '@ai-sdk/mistral';
import { createOpenAI } from '@ai-sdk/openai';
import { createOpenAICompatible } from '@ai-sdk/openai-compatible';
import { createOpenRouter } from '@openrouter/ai-sdk-provider';
import type { LanguageModel } from 'ai';
import type { SettingsReader } from '../tools/types.js';
import type { ModelProvider } from './types.js';

/**
 * Point d'accès compatible OpenAI de Model Studio, région internationale (Singapour). La doc
 * (2026-10-20) recommande d'y migrer vers `https://{WorkspaceId}.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1`,
 * propre à chaque espace : réglable par `models.dashscope.base_url`.
 */
export const DASHSCOPE_DEFAULT_BASE_URL = 'https://dashscope-intl.aliyuncs.com/compatible-mode/v1';
export const OLLAMA_DEFAULT_BASE_URL = 'http://127.0.0.1:11434/v1';

/** URL de base réglée pour les fournisseurs qui en ont une (`undefined` : celle du SDK). */
export function baseUrlFor(provider: ModelProvider, settings: SettingsReader): string | undefined {
  const setting = (key: string, fallback: string) => {
    const value = settings.get(key);
    return typeof value === 'string' && value.length > 0 ? value : fallback;
  };
  if (provider === 'dashscope') return setting('models.dashscope.base_url', DASHSCOPE_DEFAULT_BASE_URL);
  if (provider === 'ollama') return setting('models.ollama.base_url', OLLAMA_DEFAULT_BASE_URL);
  return undefined;
}

export interface ProviderConfig {
  provider: ModelProvider;
  modelId: string;
  /** Toujours passée explicitement : les SDK ne lisent jamais de variable d'environnement. */
  apiKey: string;
  baseUrl?: string;
  fetch?: typeof fetch;
}

/** Modèle du SDK pour ce fournisseur. */
export function languageModelFor({ provider, modelId, apiKey, baseUrl, fetch }: ProviderConfig): LanguageModel {
  const common = { apiKey, fetch, ...(baseUrl ? { baseURL: baseUrl } : {}) };
  switch (provider) {
    case 'anthropic':
      return createAnthropic(common)(modelId);
    case 'openai':
      return createOpenAI(common)(modelId);
    case 'deepseek':
      return createDeepSeek(common)(modelId);
    case 'google':
      return createGoogleGenerativeAI(common)(modelId);
    case 'mistral':
      return createMistral(common)(modelId);
    case 'openrouter':
      return createOpenRouter(common).chat(modelId);
    case 'dashscope':
      return createOpenAICompatible({
        name: 'dashscope',
        baseURL: baseUrl ?? DASHSCOPE_DEFAULT_BASE_URL,
        apiKey,
        fetch,
        includeUsage: true,
      }).chatModel(modelId);
    case 'ollama':
      return createOpenAICompatible({
        name: 'ollama',
        baseURL: baseUrl ?? OLLAMA_DEFAULT_BASE_URL,
        // Ollama ignore la clé ; une valeur vide évite tout en-tête d'autorisation.
        ...(apiKey ? { apiKey } : {}),
        fetch,
        includeUsage: true,
      }).chatModel(modelId);
  }
}

/** Boucle locale : `localhost`, 127.0.0.0/8, ::1. Une URL illisible compte comme en ligne. */
export function isLoopback(url: string): boolean {
  let host: string;
  try {
    host = new URL(url).hostname.toLowerCase();
  } catch {
    return false;
  }
  if (host.startsWith('[') && host.endsWith(']')) host = host.slice(1, -1);
  if (host === 'localhost' || host.endsWith('.localhost')) return true;
  // `URL` normalise déjà les adresses (IPv6 compressée, IPv4 en notation décimale).
  return host === '::1' || /^127(\.\d{1,3}){3}$/.test(host);
}
