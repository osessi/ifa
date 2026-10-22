import fr from '../i18n/fr.json';
import type { SectionId } from './sections';

/** One searchable setting; `id` is the anchor its section renders (`SettingRow` id). */
export interface SettingEntry {
  id: string;
  section: SectionId;
  label: string;
  hint?: string;
  keywords?: readonly string[];
}

const p = fr.prefs;
const v = fr.voice.settings;
const m = fr.memory.settings;
const d = p.daily;
const n = p.notify;

/**
 * Every setting the window shows, in sidebar order. Step 9 adds `triggers.*` and `modules.*`, each
 * with its rendered anchor.
 */
export const SETTINGS_INDEX: readonly SettingEntry[] = [
  { id: 'general.autostart', section: 'general', label: fr.settings.autostart.label, keywords: ['démarrage', 'démarrer', 'session', 'connexion', 'lancement'] },

  { id: 'models.preset', section: 'models', label: p.preset.title, keywords: ['économique', 'premium', 'local', 'DeepSeek', 'Claude', 'OpenAI', 'Qwen'] },
  { id: 'models.roles', section: 'models', label: p.roles.title, keywords: ['rôle', 'vision', 'image', 'usage courant', 'tâches complexes'] },
  { id: 'models.keys', section: 'models', label: p.keys.title, hint: p.keys.hint, keywords: ['clé', 'clef', 'key', 'API', 'jeton', 'token', 'fournisseur'] },
  { id: 'models.replies', section: 'models', label: p.replies.title, keywords: ['texte', 'voix haute', 'lecture'] },
  { id: 'models.cost', section: 'models', label: p.cost.title, hint: p.cost.capHint, keywords: ['prix', 'budget', 'dépense', 'plafond', 'dollars'] },
  { id: 'models.endpoints', section: 'models', label: p.endpoints.ollama, keywords: ['Ollama', 'DashScope', 'adresse', 'point d’accès', 'avancé'] },
  { id: 'models.custom_providers', section: 'models', label: p.customProviders.title, hint: p.customProviders.hint, keywords: ['compatible', 'adresse', 'avancé'] },
  { id: 'models.local', section: 'models', label: p.local.title, keywords: ['palier', 'profil', 'hors ligne', 'avancé'] },
  { id: 'models.library', section: 'models', label: p.library.title, hint: p.library.hint, keywords: ['GGUF', 'télécharger', 'hors ligne'] },

  { id: 'voice.pack', section: 'voice', label: v.pack.title, keywords: ['micro', 'microphone', 'écoute', 'télécharger', 'modèle vocal', 'Whisper'] },
  { id: 'voice.enroll', section: 'voice', label: v.enroll, keywords: ['empreinte vocale', 'reconnaissance', 'micro', 'microphone', 'écoute'] },
  { id: 'voice.voice', section: 'voice', label: v.voice, keywords: ['synthèse', 'parler', 'lecture', 'tester'] },
  { id: 'voice.push_to_talk', section: 'voice', label: v.shortcut, keywords: ['micro', 'microphone', 'écoute', 'touche', 'clavier', 'parler'] },

  { id: 'triggers.text_shortcut', section: 'triggers', label: p.shortcut.title, hint: p.shortcut.hint, keywords: ['clavier', 'touche', 'saisie', 'écrire'] },

  { id: 'daily.you', section: 'daily', label: d.firstName, hint: d.homeCityHint, keywords: ['prénom', 'nom', 'ville', 'météo', 'vous'] },
  { id: 'daily.greeting', section: 'daily', label: d.greeting, keywords: ['bonjour', 'accueil', 'saluer'] },
  { id: 'daily.recap', section: 'daily', label: d.recap.title, keywords: ['résumé', 'matin', 'journée', 'récap'] },
  { id: 'daily.calendar', section: 'daily', label: d.calendar.title, hint: d.calendar.hint, keywords: ['agenda', 'calendrier', 'Google', 'événements', 'rendez-vous'] },
  { id: 'daily.reminders', section: 'daily', label: d.reminders.title, keywords: ['rappel', 'alerte', 'répéter', 'tâche'] },

  { id: 'notifications.channels', section: 'notifications', label: n.title, hint: n.hint, keywords: ['notification', 'message', 'WhatsApp', 'mail', 'canal'] },
  { id: 'notifications.quiet', section: 'notifications', label: n.autoQuiet, hint: n.autoQuietHint, keywords: ['silence', 'réunion', 'plein écran', 'applications'] },
  { id: 'notifications.dnd', section: 'notifications', label: fr.daily.dnd.label, keywords: ['silence', 'pause'] },

  { id: 'memory.enabled', section: 'memory', label: m.enabled, keywords: ['souvenir', 'se souvenir', 'ouvrir'] },
  { id: 'memory.extraction', section: 'memory', label: m.extraction, keywords: ['souvenir', 'local', 'automatique'] },
  { id: 'memory.summaries', section: 'memory', label: m.dailyAt, keywords: ['résumé', 'soir', 'semaine'] },
  { id: 'memory.storage', section: 'memory', label: m.keepFull, keywords: ['taille', 'alléger', 'anciens', 'stockage'] },
  { id: 'memory.recall', section: 'memory', label: m.autoRecall, hint: m.autoRecallHint, keywords: ['souvenir', 'rappel'] },
  { id: 'memory.lock', section: 'memory', label: m.lock, hint: m.lockHint, keywords: ['verrou', 'Touch ID', 'mot de passe', 'biométrie'] },
  { id: 'memory.activity', section: 'memory', label: m.activity, hint: m.activityHint, keywords: ['temps', 'applications', 'suivi'] },
  { id: 'memory.never', section: 'memory', label: m.neverTitle, hint: m.neverHint, keywords: ['exclure', 'ignorer', 'applications', 'fenêtres'] },
  { id: 'memory.disk', section: 'memory', label: m.pressureTitle, keywords: ['disque', 'espace', 'stockage', 'plein'] },
  { id: 'memory.embedding', section: 'memory', label: m.embedding, keywords: ['sens', 'sémantique', 'recherche', 'modèle'] },

  { id: 'screen.permissions', section: 'screen', label: p.screen.permissions.title, hint: p.screen.permissions.hint, keywords: ['autorisation', 'accessibilité', 'enregistrement de l’écran', 'permission'] },
  { id: 'screen.sites', section: 'screen', label: p.screen.sites.title, hint: p.screen.sites.hint, keywords: ['site', 'web', 'navigateur', 'bloquer'] },
  { id: 'screen.max_steps', section: 'screen', label: p.screen.steps.title, hint: p.screen.steps.hint, keywords: ['étapes', 'limite', 'actions'] },
  { id: 'screen.credentials', section: 'screen', label: p.screen.credentials.title, hint: p.screen.credentials.hint, keywords: ['mot de passe', 'mdp', 'password', 'connexion', 'trousseau', 'login'] },

  { id: 'privacy.sensitive_apps', section: 'privacy', label: p.sensitive.title, hint: p.sensitive.hint, keywords: ['sensible', 'local', 'source', 'confidentiel', 'en ligne'] },
  { id: 'privacy.denied_apps', section: 'privacy', label: p.denied.title, hint: p.denied.hint, keywords: ['bloquer', 'interdire', 'application'] },

  { id: 'about.privacy', section: 'about', label: fr.settings.about.privacy, hint: fr.settings.about.privacyHint, keywords: ['télémétrie', 'données', 'confidentialité'] },
  { id: 'about.licences', section: 'about', label: fr.settings.about.licences, hint: fr.settings.about.licencesHint, keywords: ['licence', 'libre', 'open source'] },
];

/** Search form of a text: no accents, lower case, one apostrophe. */
export function fold(s: string): string {
  return s
    .normalize('NFD')
    .replace(/\p{M}/gu, '')
    .toLowerCase()
    .replace(/[’‘]/g, "'");
}

/** Query words that never decide a match (« le micro », « mots de passe »). */
const STOP_WORDS = new Set(['le', 'la', 'les', 'l', 'de', 'du', 'des', 'd', 'un', 'une', 'et', 'a', 'au', 'aux', 'en', 'pour', 'mon', 'ma', 'mes', 'votre', 'vos']);
/** Plural `s`/`x` dropped from words of more than 3 letters, on both sides (« clés » = « clé »). */
const singular = (w: string) => (w.length > 3 && /[sx]$/.test(w) ? w.slice(0, -1) : w);
const split = (s: string): string[] => fold(s).split(/[^\p{L}\p{N}]+/u).filter(Boolean);
const words = (s: string): string[] => split(s).map(singular);
const matches = (query: readonly string[], ws: readonly string[]) => query.every((q) => ws.some((w) => w.startsWith(q)));
const SECTION_NAMES: Record<string, string> = fr.settings.nav.sections;

/**
 * Entries whose words start with every query word; a match in the label ranks first, then in
 * the keywords (the section's name counts as one), then in the hint; then shorter labels.
 */
export function searchSettings(query: string, index: readonly SettingEntry[] = SETTINGS_INDEX, limit = 8): SettingEntry[] {
  const q = split(query)
    .filter((w) => !STOP_WORDS.has(w))
    .map(singular);
  if (q.length === 0) return [];
  const ranked: { e: SettingEntry; tier: number; at: number }[] = [];
  index.forEach((e, at) => {
    const label = words(e.label);
    const keywords = [...label, ...(e.keywords ?? []).flatMap(words), ...words(SECTION_NAMES[e.section] ?? '')];
    const all = [...keywords, ...words(e.hint ?? '')];
    const tier = matches(q, label) ? 0 : matches(q, keywords) ? 1 : matches(q, all) ? 2 : -1;
    if (tier >= 0) ranked.push({ e, tier, at });
  });
  ranked.sort((a, b) => a.tier - b.tier || a.e.label.length - b.e.label.length || a.at - b.at);
  return ranked.slice(0, limit).map((r) => r.e);
}
