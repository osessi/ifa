/**
 * A fake core with every window's fixture state (long names, one row of each kind), for the accessibility test and
 * the dev gallery: valid answers, no window, no network, no macOS prompt. Invented names only.
 */

// Long fixture strings: names that would push a row wider than its window if nothing wraps.
export const LONG = 'Jean-Christophe Dupont-Hounkpatin de la Concertation Régionale des Coopératives Agricoles';
export const now = Date.now();
const day = 86_400_000;

const episode = (id: string) => ({
  kind: 'episode', id, ts: now - day, endedAt: now - day + 60_000, source: 'voice', title: LONG, content: `${LONG}, ${LONG}`,
  importance: 0.5, effectiveImportance: 0.5, pinned: false, localOnly: false, tainted: false, extraction: 'done', conversationId: null, compacted: false,
});
const fact = {
  kind: 'fact', id: 'f1', subjectId: 'e1', subjectName: 'Awa', predicate: 'travaille_chez', objectId: null, objectName: null, value: LONG,
  statement: `Awa travaille chez ${LONG}`, level: 'fact', exclusive: false, validFrom: null, validTo: null, recordedAt: now, status: 'active',
  confidence: 0.9, importance: 0.5, effectiveImportance: 0.5, pinned: false, userEdited: false, localOnly: false, tainted: false, sourceEpisodeIds: [],
};
const entity = {
  kind: 'entity', id: 'e1', entityKind: 'person', name: LONG, aliases: ['Koffi'], firstSeenAt: now - 9 * day, lastSeenAt: now, mentionCount: 3,
  importance: 0.5, effectiveImportance: 0.5, pinned: false, localOnly: false,
};
const summary = {
  kind: 'summary', id: 's1', period: 'day', periodStart: '2026-10-21', periodEnd: '2026-10-21', content: LONG,
  stats: { conversations: 2, newFacts: 1, activity: [{ app: 'Notes', minutes: 30 }] }, localOnly: true, model: null, createdAt: now,
};
const memoryList: Record<string, unknown[]> = { episode: [episode('ep1')], fact: [fact], entity: [entity], summary: [summary] };

const libEntry = {
  id: 'qwen-small', label: LONG, repo: 'org/repo', revision: 'main', file: 'model.gguf', sizeBytes: 2e9, sha256: null, license: 'apache-2.0',
  source: 'recommended', tiers: [], recommended: true, fits: true, installed: false, verified: false, download: null,
};

// Fake core: valid fixture states; no window, no network, no macOS prompt.
const sttModel = (id: string, label: string, over: Record<string, unknown>) => ({
  id,
  label,
  engine: 'sherpa',
  languages: ['fr', 'en', 'de', 'es'],
  streaming: false,
  licence: 'CC-BY-4.0',
  use: 'product',
  params: '600M',
  sizeBytes: 6.7e8,
  missingBytes: 0,
  ramMb: 1300,
  werFr: 5.3,
  werEn: 4.8,
  speed: { x: 10.6, measured: true },
  uses: ['dictation', 'meetings'],
  available: true,
  fits: true,
  live: false,
  recommended: [],
  installed: false,
  commands: false,
  download: null,
  ...over,
});
/** The transcription library on an Intel Mac: recommended and installed, live, downloading, personal use, the commands' whisper. */
const sttModels = [
  sttModel('parakeet_tdt_v3', 'NVIDIA Parakeet TDT 0.6B v3', { recommended: ['dictation', 'meetings'], installed: true }),
  sttModel('nemotron_3_5_streaming', 'NVIDIA Nemotron 3.5 ASR Streaming 0.6B', { streaming: true, live: true, licence: 'OpenMDW-1.1', werFr: 10.8, speed: { x: 2.2, measured: true }, missingBytes: 6.8e8 }),
  sttModel('canary_180m_flash', 'NVIDIA Canary 180M Flash', { sizeBytes: 2.1e8, ramMb: 620, werFr: 8.5, speed: { x: 5.5, measured: true }, missingBytes: 1.2e8, download: { id: 'stt:canary_180m_flash', state: 'downloading', receivedBytes: 9e7, totalBytes: 2.1e8 } }),
  sttModel('cohere_transcribe', 'Cohere Transcribe', { licence: 'Apache-2.0', sizeBytes: 2.9e9, missingBytes: 2.9e9, ramMb: 3600, fits: false, werFr: 5.2, speed: { x: 1.3, measured: true } }),
  sttModel('sense_voice_small', 'SenseVoice Small', { use: 'personal', licence: 'FunASR-Model-License-1.1', languages: ['zh', 'en', 'ja', 'ko', 'yue'], werFr: null, missingBytes: 2.4e8 }),
  sttModel('whisper_small', 'Whisper small', { engine: 'whisper', licence: 'MIT', installed: true, commands: true, werFr: 13.3, speed: { x: 1.4, measured: true } }),
];

/** A meeting with Awa and Koffi: Ifa's own words heard twice (shown once), one task already in the panel. */
const meetingNote = {
  id: 'a1', title: 'Point hebdo avec la coopérative', app: 'us.zoom.xos', startedAt: now - 2 * 3600_000, seconds: 2460,
  systemState: 'capturing', voices: 'ok', localOnly: false,
  speakers: [{ id: 'me', name: null }, { id: 'p1', name: 'Awa' }, { id: 'p2', name: null }, { id: 'ifa', name: null }],
  lines: [
    { speaker: 'p1', start: 3, end: 9, text: 'Bonjour à tous. On commence par les livraisons de la semaine ?' },
    { speaker: 'me', start: 10, end: 16, text: 'Oui. Le camion part mardi, je prépare le devis pour la coopérative.' },
    { speaker: 'p2', start: 17, end: 30, text: LONG },
    { speaker: 'ifa', start: 31, end: 34, text: 'Vous avez un rendez-vous à 15 h.' },
    { speaker: 'ifa', start: 31.2, end: 34.1, text: 'Vous avez un rendez-vous à 15 h.' },
    { speaker: 'p1', start: 95, end: 99, text: 'Koffi, vous relancez le transporteur ?' },
  ],
  gaps: [],
  summary: 'La livraison part mardi. Vous préparez le devis ; Koffi relance le transporteur.',
  decisions: ['Livraison mardi matin', 'Devis envoyé avant jeudi'],
  tasks: [
    { title: 'Préparer le devis pour la coopérative', owner: 'Vous', due: '2026-10-29', taskId: null },
    { title: 'Relancer le transporteur', owner: 'Koffi', due: null, taskId: null },
    { title: 'Envoyer le compte rendu', owner: 'Vous', due: null, taskId: 't9' },
  ],
};

export const answers: Record<string, unknown> = {
  meetings_list: { items: [{ id: 'a1', title: meetingNote.title, startedAt: meetingNote.startedAt, seconds: 2460, tasks: 3 }, { id: 'b2', title: null, startedAt: now - 3 * day, seconds: 900, tasks: 0 }] },
  meetings_get: { meeting: meetingNote },
  meetings_waiting: [{ id: 'c3', startedAt: now - day, seconds: 1260, failed: false }],
  meetings_markdown: { markdown: '# Point hebdo' },
  setup_state: { step: 'welcome', completed: false },
  voice_status: { state: 'idle', enrolled: true, mic: 'authorized', enrolling: false },
  voice_pack_status: { files: [], missingBytes: 1.1e9, freeBytes: 40e9, downloading: false },
  voice_list_voices: [
    { id: 'com.apple.voice.compact.fr-FR.Thomas', name: 'Thomas', lang: 'fr-FR', quality: 'default' },
    { id: 'com.apple.voice.enhanced.fr-CA.Amelie', name: 'Amélie', lang: 'fr-CA', quality: 'enhanced' },
    { id: 'com.apple.voice.compact.en-US.Samantha', name: 'Samantha', lang: 'en-US', quality: 'default' },
  ],
  screen_permissions: { screenRecording: 'denied', accessibility: 'granted' },
  a11y_prefs: { reduceMotion: false, increaseContrast: false, reduceTransparency: false },
  models_catalog: {
    entries: [],
    presets: {
      openrouter: { general: { provider: 'openrouter', model: 'or-a' }, complex: { provider: 'openrouter', model: 'or-b' }, vision: { provider: 'openrouter', model: 'or-b' } },
      economique: { general: { provider: 'deepseek', model: 'ds-a' }, complex: { provider: 'deepseek', model: 'ds-b' }, vision: null },
      premium: { general: { provider: 'anthropic', model: 'an-a' }, complex: { provider: 'anthropic', model: 'an-a' }, vision: null },
      local: { general: null, complex: null, vision: null },
    },
  },
  models_openrouter_catalog: {
    models: [
      { id: 'deepseek/deepseek-v4.1-flash-1017', label: 'DeepSeek: DeepSeek V4.1 Flash 1017', vision: true, priceInPerM: 0.3, priceOutPerM: 1.2 },
      { id: 'anthropic/claude-haiku-5.5', label: 'Anthropic: Claude Haiku 5.5', vision: true, priceInPerM: 0.1, priceOutPerM: 0.5 },
      { id: 'vendor/text-only-model-with-a-very-long-identifier-that-must-wrap-inside-its-card', label: LONG, vision: false, priceInPerM: 0.05, priceOutPerM: 0.2 },
      { id: 'openrouter/auto', label: 'Auto Router', vision: true, priceInPerM: null, priceOutPerM: null },
    ],
  },
  provider_keys_status: {},
  custom_provider_keys_status: {},
  custom_providers_get: [],
  usage_summary: { rows: [] },
  models_local_library: { tier: 'cpu', detectedTier: 'cpu', freeBytes: 41e9, dir: '', models: [libEntry] },
  stt_list: { models: sttModels, chosen: { dictation: 'parakeet_tdt_v3', meetings: 'parakeet_tdt_v3' }, freeBytes: 41e9 },
  dictation_stats: {
    words: 12480, dictations: 312, wordsPerMinute: 138, minutesSaved: 184, streak: 6, todayWords: 420,
    topApps: [['com.apple.mail', 6200], ['com.tinyspeck.slackmacgap', 3100], ['com.apple.Notes', 1400]],
  },
  memory_stats: {
    episodes: 1, facts: 1, entities: 1, summaries: 1, pendingExtraction: 0, waitingLocal: 0, dbBytes: 1e6, storageHistory: [],
    embeddingState: 'ready', embeddingMode: 'hybrid', pressure: null,
  },
  activity_filter_get: { filter: { neverBundleIds: [], neverTitlePatterns: [] }, floor: { neverBundleIds: [], neverTitlePatterns: [] } },
  denied_apps_get: ['com.exemple.banque'],
  denied_sites_get: ['banque.exemple'],
  credentials_list: [{ id: 'c1', site: 'banque.exemple', username: LONG }],
  calendar_status: 'not_determined',
  panel_snapshot: {
    reminders: [{ id: 'r1', title: LONG, dueAt: now, state: 'ringing', late: false }],
    tasks: [{ id: 't1', title: LONG, status: 'open', dueAt: null }],
    jobs: [{ id: 'j1', kind: 'other', label: LONG, startedAt: now, state: 'running' }],
    actions: [{ at: now, summary: LONG, status: 'ok' }],
    dnd: null,
    lastRecapId: null,
  },
  automations_list: {
    items: [{ id: 'a1', title: LONG, instruction: 'x', state: 'active', schedule: { times: ['18:00'], date: '2026-10-22', repeat: null }, nextRunAt: null, lastRun: null, sends: null }],
  },
  memory_merges: { candidates: [] },
  // Step 9: one module of each origin; step 5: one send grant.
  modules_list: {
    items: [
      { id: 'weather', kind: 'builtin', name: 'weather', enabled: true, builtin: true, permissions: { network: 'any', read: [], write: [] }, tools: [], status: 'idle' },
      {
        id: 'notes', kind: 'mcp_stdio', name: LONG, enabled: true, builtin: false, permissions: { network: { hosts: ['api.exemple.org'] }, read: ['/Users/awa/Notes'], write: [] },
        tools: [{ exposedName: 'notes_find', name: LONG, risk: 'read', pinned: 'changed' }], status: 'needs_approval',
      },
    ],
  },
  taps_hardware: { sideAvailable: true },
  send_grants_list: [{ automationId: 'a1', grantId: 'g1', appName: LONG, createdAt: now }],
  memory_screen_time: { days: [{ day: '2026-10-21', from: now - day, to: now, totalMinutes: 90, apps: [{ bundleId: 'com.apple.Notes', app: LONG, minutes: 90 }] }] },
  memory_audit_list: { rows: [{ id: 1, ts: now, actor: 'legba', action: 'tool.decision', tool: 'open', trigger: 'voice', outcome: 'approved', risk: 'external' }], next: null },
};

/** Settings a gallery page sets (unset otherwise: every default shows). */
export const settingsValues: Record<string, unknown> = {};

/** The fake core's answer to `cmd`. */
export function fakeAnswer(cmd: string, args?: { params?: { kind?: string }; key?: string }): unknown {
  if (cmd === 'settings_get') return settingsValues[args?.key ?? ''] ?? null;
  if (cmd === 'memory_list') return { items: memoryList[args?.params?.kind ?? ''] ?? [], next: null };
  return answers[cmd] ?? null;
}
