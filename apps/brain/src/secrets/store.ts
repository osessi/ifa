import { providerKeyEntry, type ProviderId } from './providers.js';
import { registerSecret } from '../log/redact.js';
import type { RpcServer } from '../rpc/server.js';

export type { ProviderId } from './providers.js';

/**
 * Clés d'API des fournisseurs, demandées au cœur (coffre système) et gardées en mémoire seulement.
 * Le cache est invalidé par la notification `secrets.changed`.
 */
export class SecretStore {
  private readonly cache = new Map<string, Promise<string | null>>();

  constructor(private readonly server: RpcServer) {
    server.onNotification('secrets.changed', ({ name }) => this.invalidate(name));
  }

  get(provider: ProviderId): Promise<string | null> {
    const name = providerKeyEntry(provider);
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
