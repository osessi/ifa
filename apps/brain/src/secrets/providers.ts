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
