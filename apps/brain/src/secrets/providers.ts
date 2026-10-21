import { MODULE_SLUG_RE } from '@ifa/protocol';

/** Miroir de `PROVIDERS` dans `crates/ifa-vault`. */
export const PROVIDER_IDS = [
  'anthropic',
  'openai',
  'deepseek',
  'google',
  'mistral',
  'openrouter',
  'dashscope',
] as const;

export type ProviderId = (typeof PROVIDER_IDS)[number];

/** Nom de l'entrée du coffre pour la clé d'un fournisseur (miroir de `provider_key_entry`). */
export const providerKeyEntry = (provider: ProviderId): string => `provider.${provider}.api_key`;

/**
 * Identifiant d'un fournisseur personnalisé (point d'accès compatible OpenAI à clé), enregistré
 * par l'interface auprès du cœur ; le cerveau ne peut pas en enregistrer (miroir de
 * `is_custom_provider_slug`).
 */
export const CUSTOM_PROVIDER_SLUG_RE = /^[a-z0-9-]{1,32}$/;

/** Nom de l'entrée du coffre pour la clé d'un fournisseur personnalisé (miroir de `custom_provider_key_entry`). */
export function customProviderKeyEntry(slug: string): string {
  if (!CUSTOM_PROVIDER_SLUG_RE.test(slug)) throw new Error('identifiant de fournisseur personnalisé invalide');
  return `provider-key:custom:${slug}`;
}

/** Module slug (mirror of `is_module_slug`); the protocol holds the one copy. */
export { MODULE_SLUG_RE };
/** Module secret name, an environment-variable name (mirror of `is_module_secret_name`). */
export const MODULE_SECRET_NAME_RE = /^[A-Z][A-Z0-9_]{0,63}$/;

/** Vault entry of a module secret (mirror of `module_secret_entry`). */
export function moduleSecretEntry(slug: string, name: string): string {
  if (!MODULE_SLUG_RE.test(slug) || !MODULE_SECRET_NAME_RE.test(name)) throw new Error('invalid module secret name');
  return `module-secret:${slug}:${name}`;
}

/**
 * Vault entry of a module's OAuth access token (`module-oauth:<slug>:access`), refreshed by the
 * core; the module's other OAuth entries (refresh token, client secret) are never served.
 */
export function moduleOAuthAccessEntry(slug: string): string {
  if (!MODULE_SLUG_RE.test(slug)) throw new Error('invalid module id');
  return `module-oauth:${slug}:access`;
}
