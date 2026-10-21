import { z } from 'zod';
import type { SettingsReader } from '../tools/types.js';

export interface MemorySettings {
  enabled: boolean;
  extractionMode: 'auto' | 'local';
  dailyAt: string;
  weeklyDay: number;
  decayEnabled: boolean;
  /** `null`: compaction off (default, owner decision). */
  compactAfterDays: number | null;
  viewRequiresUnlock: boolean;
  autoRecall: boolean;
  autoRecallMaxItems: number;
  embeddingModel: string | null;
  activityEnabled: boolean;
  activityRetentionDays: number;
  language: string;
  /** Storage pressure (owner decision): under this much free disk, the owner is told to free space. */
  pressureMinFreeGb: number;
  /** Memory database budget; `null`: none. */
  pressureMaxDbMb: number | null;
  /** Extreme case only: old episodes may be condensed once the owner has been told. */
  pressureCondense: boolean;
}

const int = (min: number, max: number) => z.number().int().min(min).max(max);

/** Memory and activity settings; a missing or malformed value falls back to its default. */
export function readMemorySettings(settings: SettingsReader): MemorySettings {
  const pick = <T>(key: string, schema: z.ZodType<T>, fallback: T): T => {
    const r = schema.safeParse(settings.get(key));
    return r.success ? r.data : fallback;
  };
  return {
    enabled: pick('memory.enabled', z.boolean(), true),
    extractionMode: pick('memory.extraction_mode', z.enum(['auto', 'local']), 'auto'),
    dailyAt: pick('memory.summary.daily_at', z.string().regex(/^([01]\d|2[0-3]):[0-5]\d$/), '21:30'),
    weeklyDay: pick('memory.summary.weekly_day', int(0, 6), 0),
    decayEnabled: pick('memory.decay.enabled', z.boolean(), true),
    compactAfterDays: pick('memory.decay.compact_after_days', int(30, 3650).nullable(), null),
    viewRequiresUnlock: pick('memory.view_requires_unlock', z.boolean(), true),
    autoRecall: pick('memory.auto_recall', z.boolean(), true),
    autoRecallMaxItems: pick('memory.auto_recall.max_items', int(3, 5), 5),
    embeddingModel: pick('memory.embedding.model', z.string().min(1).max(200).nullable(), null),
    activityEnabled: pick('activity.enabled', z.boolean(), true),
    activityRetentionDays: pick('activity.retention_days', int(7, 3650), 90),
    language: pick('user.language', z.string().regex(/^[a-z]{2,3}(-[A-Za-z0-9]{2,8})?$/), 'fr'),
    pressureMinFreeGb: pick('memory.pressure.min_free_gb', int(1, 1000), 5),
    pressureMaxDbMb: pick('memory.pressure.max_db_mb', int(100, 10_000_000).nullable(), null),
    pressureCondense: pick('memory.pressure.condense', z.boolean(), true),
  };
}
