import { sourcePolicy } from '../../legba/sources.js';
import type { SettingsReader } from '../../tools/types.js';
import type { RecapSource } from './types.js';

/** Recap sources at most (protocol cap on `Recap.sources`). */
export const RECAP_SOURCES_MAX = 32;

export class RecapRegistry {
  private readonly sources: RecapSource[] = [];

  register(s: RecapSource): void {
    if (this.sources.some((x) => x.id === s.id)) throw new Error(`recap source already registered: ${s.id}`);
    if (this.sources.length >= RECAP_SOURCES_MAX) throw new Error('too many recap sources');
    this.sources.push(s);
  }

  /** In registration order: unavailable sources are skipped, `recap.sources[id] === false` turns a source off; a refused source is never returned. */
  enabled(settings: SettingsReader): RecapSource[] {
    const raw = settings.get('recap.sources');
    const switches = typeof raw === 'object' && raw !== null && !Array.isArray(raw) ? (raw as Record<string, unknown>) : {};
    return this.sources.filter(
      (s) =>
        (s.available?.(settings) ?? true) &&
        !(Object.hasOwn(switches, s.id) && switches[s.id] === false) &&
        sourcePolicy(settings, s.id) !== 'refuse',
    );
  }
}
