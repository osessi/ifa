import { customProviderKeyEntry, moduleOAuthAccessEntry, moduleSecretEntry, providerKeyEntry, type ProviderId } from './providers.js';
import { registerSecret } from '../log/redact.js';
import type { RpcServer } from '../rpc/server.js';

export type { ProviderId } from './providers.js';

/**
 * Clés d'API des fournisseurs (intégrés ou personnalisés), demandées au cœur (coffre système) et gardées en mémoire seulement.
 * Le cache est invalidé par la notification `secrets.changed`.
 */
/** Clé et origine à laquelle le cœur la lie (`null` : clé sans origine liée). */
export interface SecretEntry {
  value: string | null;
  origin: string | null;
}

export class SecretStore {
  private readonly cache = new Map<string, Promise<SecretEntry>>();

  constructor(private readonly server: RpcServer) {
    server.onNotification('secrets.changed', ({ name }) => this.invalidate(name));
  }

  async get(provider: ProviderId): Promise<string | null> {
    return (await this.entry(provider)).value;
  }

  /** Clé d'un fournisseur intégré, avec l'origine liée par le cœur (DashScope). */
  entry(provider: ProviderId): Promise<SecretEntry> {
    return this.fetch(providerKeyEntry(provider));
  }

  /**
   * Clé d'un fournisseur personnalisé et son origine ; le cœur ne la sert que si l'identifiant
   * a été enregistré depuis l'interface. Identifiant mal formé : rejet, sans requête.
   */
  getCustom(slug: string): Promise<SecretEntry> {
    try {
      return this.fetch(customProviderKeyEntry(slug));
    } catch (e) {
      return Promise.reject(e);
    }
  }

  /**
   * A module secret and the origin the core binds it to (`null`: a local module). The core
   * serves it only for a registered slug that lists the name. Malformed: rejected, no request.
   */
  getModule(slug: string, name: string): Promise<SecretEntry> {
    try {
      return this.fetch(moduleSecretEntry(slug, name));
    } catch (e) {
      return Promise.reject(e);
    }
  }

  /**
   * A module's OAuth access token and its bound origin. Never cached: the core refreshes it
   * before it expires, so each call asks the core. Malformed slug: rejected, no request.
   */
  async getModuleOAuth(slug: string): Promise<SecretEntry> {
    const { value, origin } = await this.server.request('secrets.get', { name: moduleOAuthAccessEntry(slug) });
    if (value !== null) registerSecret(value);
    return { value, origin: origin ?? null };
  }

  private fetch(name: string): Promise<SecretEntry> {
    let pending = this.cache.get(name);
    if (!pending) {
      pending = this.server.request('secrets.get', { name }).then(({ value, origin }) => {
        if (value !== null) registerSecret(value);
        return { value, origin: origin ?? null };
      });
      this.cache.set(name, pending);
      // Une erreur (délai, cœur absent) ne reste pas en cache.
      pending.catch(() => {
        if (this.cache.get(name) === pending) this.cache.delete(name);
      });
    }
    return pending;
  }

  invalidate(name: string): void {
    this.cache.delete(name);
  }
}
