import { createAnthropic } from '@ai-sdk/anthropic';
import { createDeepSeek } from '@ai-sdk/deepseek';
import { createGoogleGenerativeAI } from '@ai-sdk/google';
import { createMistral } from '@ai-sdk/mistral';
import { createOpenAI } from '@ai-sdk/openai';
import { createOpenAICompatible } from '@ai-sdk/openai-compatible';
import { createOpenRouter } from '@openrouter/ai-sdk-provider';
import type { LanguageModel } from 'ai';
import type { SettingsReader } from '../tools/types.js';
import type { CloudProvider, ModelProvider, ProviderId } from './types.js';

/**
 * URL de base de chaque fournisseur, toujours passée au SDK : sans elle, les SDK liraient
 * `ANTHROPIC_BASE_URL`, `OPENAI_BASE_URL`… dans l'environnement, et la clé partirait ailleurs.
 * Valeurs par défaut des SDK (vérifiées le 2026-10-20 dans leurs sources).
 *
 * Model Studio (DashScope) : point d'accès compatible OpenAI, région internationale (Singapour).
 * La doc (2026-10-20) recommande d'y migrer vers
 * `https://{WorkspaceId}.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1`, propre à chaque
 * espace : choisi dans l'interface parmi les points d'accès officiels et tenu par le cœur.
 */
export const PROVIDER_BASE_URLS: Readonly<Record<ProviderId, string>> = {
  anthropic: 'https://api.anthropic.com/v1',
  openai: 'https://api.openai.com/v1',
  deepseek: 'https://api.deepseek.com',
  google: 'https://generativelanguage.googleapis.com/v1beta',
  mistral: 'https://api.mistral.ai/v1',
  openrouter: 'https://openrouter.ai/api/v1',
  dashscope: 'https://dashscope-intl.aliyuncs.com/compatible-mode/v1',
};
export const DASHSCOPE_DEFAULT_BASE_URL = PROVIDER_BASE_URLS.dashscope;
export const OLLAMA_DEFAULT_BASE_URL = 'http://127.0.0.1:11434/v1';

/**
 * URL de base acceptable pour un point d'accès réglé par l'utilisateur : https, ou http sur la
 * boucle locale ; jamais d'identifiants dans l'URL.
 */
export function isAllowedBaseUrl(url: string): boolean {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return false;
  }
  if (parsed.username || parsed.password) return false;
  return parsed.protocol === 'https:' || (parsed.protocol === 'http:' && isLoopback(url));
}

/**
 * URL de base réglée dans le cerveau : seulement `models.ollama.base_url` (sans clé). Le point
 * d'accès DashScope est tenu par le cœur et vient avec la clé (`secrets.get` → `origin`) ;
 * les autres fournisseurs ont une URL fixe.
 */
export function baseUrlFor(provider: ModelProvider, settings: SettingsReader): string | undefined {
  if (provider !== 'ollama') return undefined;
  const value = settings.get('models.ollama.base_url');
  return typeof value === 'string' && isAllowedOllamaUrl(value) ? value : OLLAMA_DEFAULT_BASE_URL;
}

/**
 * URL d'Ollama acceptable : http ou https (Ollama sur une autre machine du réseau local parle
 * souvent http), jamais d'identifiants dans l'URL ; sinon, l'adresse par défaut.
 */
export function isAllowedOllamaUrl(url: string): boolean {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return false;
  }
  if (parsed.username || parsed.password) return false;
  return parsed.protocol === 'http:' || parsed.protocol === 'https:';
}

/** Origine (`schéma://hôte[:port]`) d'une URL ; `null` si elle est illisible. */
export function originOf(url: string): string | null {
  try {
    return new URL(url).origin;
  } catch {
    return null;
  }
}

/** URL compatible OpenAI de DashScope pour une origine tenue par le cœur. */
export const dashscopeBaseUrl = (origin: string): string => `${origin}/compatible-mode/v1`;

export interface ProviderConfig {
  provider: CloudProvider;
  modelId: string;
  /** Toujours passée explicitement : les SDK ne lisent jamais de variable d'environnement. */
  apiKey: string;
  /** Pris en compte pour `dashscope`, `ollama` et `openai-compatible` seulement. */
  baseUrl?: string;
  fetch?: typeof fetch;
}

/** Modèle du SDK pour ce fournisseur. */
export function languageModelFor({ provider, modelId, apiKey, baseUrl, fetch }: ProviderConfig): LanguageModel {
  const fixed = (id: ProviderId) => ({ apiKey, fetch, baseURL: PROVIDER_BASE_URLS[id] });
  switch (provider) {
    case 'anthropic':
      return createAnthropic(fixed(provider))(modelId);
    case 'openai':
      return createOpenAI(fixed(provider))(modelId);
    case 'deepseek':
      return createDeepSeek(fixed(provider))(modelId);
    case 'google':
      return createGoogleGenerativeAI(fixed(provider))(modelId);
    case 'mistral':
      return createMistral(fixed(provider))(modelId);
    case 'openrouter':
      return createOpenRouter(fixed(provider)).chat(modelId);
    case 'dashscope':
      return createOpenAICompatible({
        name: 'dashscope',
        baseURL: baseUrl ?? DASHSCOPE_DEFAULT_BASE_URL,
        apiKey,
        fetch,
        includeUsage: true,
      }).chatModel(modelId);
    case 'ollama':
    case 'openai-compatible':
      return createOpenAICompatible({
        name: provider,
        baseURL: baseUrl ?? OLLAMA_DEFAULT_BASE_URL,
        // Sans clé : aucun en-tête d'autorisation.
        ...(apiKey ? { apiKey } : {}),
        fetch,
        includeUsage: true,
      }).chatModel(modelId);
  }
}

/**
 * Boucle locale littérale : `localhost`, 127.0.0.0/8, ::1 (pas `*.localhost`, que rien ne
 * garantit local). Une URL illisible compte comme en ligne.
 */
export function isLoopback(url: string): boolean {
  let host: string;
  try {
    host = new URL(url).hostname.toLowerCase();
  } catch {
    return false;
  }
  if (host.startsWith('[') && host.endsWith(']')) host = host.slice(1, -1);
  if (host === 'localhost') return true;
  // `URL` normalise déjà les adresses (IPv6 compressée, IPv4 en notation décimale).
  return host === '::1' || /^127(\.\d{1,3}){3}$/.test(host);
}
