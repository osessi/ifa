import { customProviderKeyEntry, providerKeyEntry, type ProviderId } from './providers.js';
import { registerSecret } from '../log/redact.js';
import type { RpcServer } from '../rpc/server.js';

export type { ProviderId } from './providers.js';

/**
 * Clés d'API des fournisseurs (intégrés ou personnalisés), demandées au cœur (coffre système) et gardées en mémoire seulement.
 * Le cache est invalidé par la notification `secrets.changed`.
 */
export class SecretStore {
  private readonly cache = new Map<string, Promise<string | null>>();

  constructor(private readonly server: RpcServer) {
    server.onNotification('secrets.changed', ({ name }) => this.invalidate(name));
  }

  get(provider: ProviderId): Promise<string | null> {
    return this.fetch(providerKeyEntry(provider));
  }

  /**
   * Clé d'un fournisseur personnalisé ; le cœur ne la sert que si l'identifiant a été
   * enregistré depuis l'interface. Identifiant mal formé : rejet, sans requête.
   */
  getCustom(slug: string): Promise<string | null> {
    try {
      return this.fetch(customProviderKeyEntry(slug));
    } catch (e) {
      return Promise.reject(e);
    }
  }

  private fetch(name: string): Promise<string | null> {
    let pending = this.cache.get(name);
    if (!pending) {
      pending = this.server.request('secrets.get', { name }).then(({ value }) => {
        if (value !== null) registerSecret(value);
        return value;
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
