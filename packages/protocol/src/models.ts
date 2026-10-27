import { z } from 'zod';

/** Préréglages des rôles de modèles (contenu dans `apps/brain/src/models/catalog.ts`). */
export const PRESET_IDS = ['openrouter', 'economique', 'premium', 'premium_openai', 'local'] as const;
export type PresetId = (typeof PRESET_IDS)[number];

/** Réglage `models.preset` : préréglage appliqué, `custom` (rôles modifiés) ou `null` (aucun choix). */
export const presetSettingSchema = z.enum([...PRESET_IDS, 'custom']).nullable();
export type PresetSetting = z.infer<typeof presetSettingSchema>;

/**
 * Paliers du modèle local (contenu dans `apps/brain/src/models/local/tiers.ts`). `cuda-*` et
 * `vulkan-*` sont réservés (étape 11) : jamais choisis.
 */
export const TIER_IDS = ['cpu-s', 'cpu-m', 'metal-s', 'metal-m', 'metal-l', 'cuda-s', 'cuda-m', 'cuda-l', 'vulkan-s', 'vulkan-m', 'vulkan-l'] as const;
export const tierIdSchema = z.enum(TIER_IDS);
export type TierId = z.infer<typeof tierIdSchema>;

export const residencySchema = z.enum(['resident', 'on_demand']);
export type Residency = z.infer<typeof residencySchema>;

/** `unavailable` : le processus du modèle local s'est arrêté deux fois ; plus relancé. */
export const localModelStateSchema = z.enum(['absent', 'loading', 'ready', 'disabled', 'unavailable']);
export type LocalModelState = z.infer<typeof localModelStateSchema>;

const roleSlot = z.object({
  configured: z.boolean(),
  provider: z.string().nullable(),
  model: z.string().nullable(),
  keyPresent: z.boolean(),
  online: z.boolean(),
  /** Rôle réellement servi après repli (`complex → general → local_simple`). */
  effectiveRole: z.enum(['local_simple', 'general', 'complex', 'vision']).nullable(),
});

/** Rendu par `models.status` (Task 10). */
export const modelsStatusSchema = z.object({
  local: z.object({
    tier: tierIdSchema,
    detectedTier: tierIdSchema,
    residency: residencySchema,
    /** Modèle de la bibliothèque locale qui tient `local_simple`. */
    modelId: z.string().nullable(),
    state: localModelStateSchema,
    reason: z.string(),
    /** Palier proposé par les réglages (jamais appliqué sans l'utilisateur). */
    suggestedTier: tierIdSchema.nullable(),
  }),
  roles: z.object({ general: roleSlot, complex: roleSlot, vision: roleSlot }),
  preset: z.string().nullable(),
});
export type ModelsStatus = z.infer<typeof modelsStatusSchema>;

/** Code JSON-RPC des erreurs de la bibliothèque locale : le message est le code (`LocalDownloadError`). */
export const LOCAL_MODEL_ERROR_CODE = -32040;

/** Étapes d'un téléchargement de modèle local (notification `models.local.progress`). */
export const localDownloadStateSchema = z.enum(['downloading', 'verifying', 'done', 'error', 'cancelled']);
export type LocalDownloadState = z.infer<typeof localDownloadStateSchema>;

export const localDownloadErrorSchema = z.enum([
  'invalid_ref',
  'not_found',
  'gated',
  'forbidden_host',
  'disk_full',
  'size_mismatch',
  'checksum_mismatch',
  'network',
  'busy',
  'io',
  /** Fichier déjà installé depuis un autre commit : à supprimer avant de le remplacer. */
  'exists',
  /** Taille inconnue : espace disque non vérifiable, téléchargement refusé. */
  'unknown_size',
  /** A pinned file whose SHA-256 differs: deleted, never loaded. */
  'hash_mismatch',
]);
export type LocalDownloadError = z.infer<typeof localDownloadErrorSchema>;

/** Notification cerveau → cœur `models.local.progress` (relayée à l'interface). */
export const localDownloadProgressSchema = z.object({
  id: z.string(),
  state: localDownloadStateSchema,
  receivedBytes: z.number().int().nonnegative(),
  totalBytes: z.number().int().nonnegative().nullable(),
  error: localDownloadErrorSchema.optional(),
});
export type LocalDownloadProgress = z.infer<typeof localDownloadProgressSchema>;

/** Fiche de la bibliothèque locale : modèle recommandé, ou GGUF ajouté par l'utilisateur. */
export const localLibraryEntrySchema = z.object({
  id: z.string(),
  label: z.string(),
  repo: z.string(),
  revision: z.string(),
  file: z.string(),
  sizeBytes: z.number().int().nonnegative().nullable(),
  sha256: z.string().nullable(),
  license: z.string().nullable(),
  source: z.enum(['recommended', 'custom']),
  /** Paliers pour lesquels ce modèle est le modèle recommandé. */
  tiers: z.array(tierIdSchema),
  /** Modèle du palier choisi pour cette machine. */
  recommended: z.boolean(),
  /** Tient dans la mémoire de cette machine. */
  fits: z.boolean(),
  installed: z.boolean(),
  /**
   * Installed and its SHA-256 came from a trusted source (the pinned table or Hugging Face LFS
   * metadata) and matched; `false` for a file whose hash was only computed on this computer.
   */
  verified: z.boolean(),
  download: localDownloadProgressSchema.nullable(),
  /** Model family; absent means `llm`. */
  group: z.enum(['llm', 'embedding']).optional(),
});
export type LocalLibraryEntry = z.infer<typeof localLibraryEntrySchema>;

/** Désigne un GGUF à télécharger : modèle de la bibliothèque, dépôt + fichier, ou URL Hugging Face. */
export const localDownloadParamsSchema = z.union([
  z.object({ id: z.string().min(1).max(200) }).strict(),
  z
    .object({
      repo: z.string().min(1).max(200),
      file: z.string().min(1).max(300),
      revision: z.string().min(1).max(100).optional(),
    })
    .strict(),
  z.object({ url: z.string().min(1).max(600) }).strict(),
]);
export type LocalDownloadParams = z.infer<typeof localDownloadParamsSchema>;

/** Download id of the voice pack on `models.local.progress`. */
export const VOICE_PACK_DOWNLOAD_ID = 'voice_pack';
/** Download id of the optional « Dictée et réunions » pack (Parakeet v3, diarization) on `models.local.progress`. */
export const ASR_PACK_DOWNLOAD_ID = 'asr_pack';

/** One file of the voice pack (`models.voice_pack.status`). */
export const voicePackFileSchema = z.object({
  id: z.string(),
  sizeBytes: z.number().int().nonnegative(),
  present: z.boolean(),
  /** Present and matching its pinned SHA-256. */
  verified: z.boolean(),
});
export type VoicePackFile = z.infer<typeof voicePackFileSchema>;

export const voicePackStatusSchema = z.object({
  files: z.array(voicePackFileSchema),
  /** Bytes still to download (files not verified). */
  missingBytes: z.number().int().nonnegative(),
  /** Free space of the voice models folder (`null`: unknown). */
  freeBytes: z.number().nullable(),
  /** A download is running. */
  downloading: z.boolean(),
});
export type VoicePackStatus = z.infer<typeof voicePackStatusSchema>;

export const voicePackDownloadResultSchema = z.union([
  z.object({ started: z.literal(true) }),
  z.object({ error: z.enum(['disk_full', 'busy']) }),
]);
export type VoicePackDownloadResult = z.infer<typeof voicePackDownloadResultSchema>;

/** Uses a transcription model can be chosen for (« Ifa » commands stay on whisper). */
export const STT_USES = ['dictation', 'meetings'] as const;
export const sttUseSchema = z.enum(STT_USES);
export type SttUse = z.infer<typeof sttUseSchema>;

/** Download id of a transcription library model on `models.local.progress`: `stt:<model id>`. */
export const sttDownloadId = (id: string): string => `stt:${id}`;

/** One model of the transcription library (`models.stt.list`), for this machine. */
export const sttModelEntrySchema = z.object({
  id: z.string(),
  label: z.string(),
  engine: z.enum(['sherpa', 'whisper']),
  /** ISO 639-1 codes (and `yue`, `haw`…) the model transcribes. */
  languages: z.array(z.string()),
  /** Text while the person speaks. */
  streaming: z.boolean(),
  licence: z.string(),
  /** `personal`: the weights' licence is not cleared for a product; hidden unless asked for, downloaded only after the owner's acknowledgement. */
  use: z.enum(['product', 'personal']),
  params: z.string(),
  sizeBytes: z.number().int().nonnegative(),
  /** Bytes still to download. */
  missingBytes: z.number().int().nonnegative(),
  /** Peak memory while transcribing (measured), MB. */
  ramMb: z.number().nullable(),
  /** FLEURS word error rate, %. */
  werFr: z.number().nullable(),
  werEn: z.number().nullable(),
  /** Times faster than real time on this kind of machine; `measured` false: a reference CPU's figure. */
  speed: z.object({ x: z.number().nullable(), measured: z.boolean() }),
  uses: z.array(sttUseSchema),
  /** Its engine runs on this platform. */
  available: z.boolean(),
  /** Fits in this machine's memory. */
  fits: z.boolean(),
  /** Streaming and fast enough here for live text. */
  live: z.boolean(),
  /** Uses this model is the recommendation for on this machine. */
  recommended: z.array(sttUseSchema),
  installed: z.boolean(),
  /** Holds the « Ifa » commands' whisper: never deleted from here. */
  commands: z.boolean(),
  download: localDownloadProgressSchema.nullable(),
});
export type SttModelEntry = z.infer<typeof sttModelEntrySchema>;

export const sttLibrarySchema = z.object({
  models: z.array(sttModelEntrySchema),
  /** Model serving each use: the owner's installed choice, else the recommendation. */
  chosen: z.object({ dictation: z.string(), meetings: z.string() }),
  freeBytes: z.number().nullable(),
});
export type SttLibrary = z.infer<typeof sttLibrarySchema>;

/** Code JSON-RPC des refus de la bibliothèque de transcription : le message est le code. */
export const STT_ERROR_CODE = -32041;
export const sttErrorSchema = z.enum(['unknown_model', 'unavailable', 'personal_use', 'not_installed', 'wrong_use', 'commands', 'busy', 'disk_full']);
export type SttError = z.infer<typeof sttErrorSchema>;
