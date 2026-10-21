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
