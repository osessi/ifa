import { z } from 'zod';

/** Préréglages des rôles de modèles (contenu dans `apps/brain/src/models/catalog.ts`). */
export const PRESET_IDS = ['economique', 'premium', 'premium_openai', 'local'] as const;
export type PresetId = (typeof PRESET_IDS)[number];

/** Réglage `models.preset` : préréglage appliqué, `custom` (rôles modifiés) ou `null` (aucun choix). */
export const presetSettingSchema = z.enum([...PRESET_IDS, 'custom']).nullable();
export type PresetSetting = z.infer<typeof presetSettingSchema>;
