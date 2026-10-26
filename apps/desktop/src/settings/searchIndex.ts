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
const g = fr.settings.general;
const sv = fr.settings.voice;
const tr = fr.settings.triggers;
const n = p.notify;
const tk = fr.triggers.hotkeys;
const tt = fr.triggers.taps;
const te = fr.triggers.events;
const ta = p.tasks;
const mo = fr.modules;
const st = fr.transcription;
const dc = fr.dictation;
const ca = fr.calls;

/** Every setting the window shows, in sidebar order, each with its rendered anchor. */
export const SETTINGS_INDEX: readonly SettingEntry[] = [
  { id: 'general.first_name', section: 'general', label: g.firstName, hint: g.firstNameHint, keywords: ['prénom', 'nom', 'vous', 'appeler'] },
  { id: 'general.theme', section: 'general', label: g.theme, hint: g.themeHint, keywords: ['apparence', 'clair', 'sombre', 'mode sombre', 'nuit'] },
  { id: 'general.accent', section: 'general', label: g.accent, keywords: ['apparence', 'couleur', 'indigo', 'laiton', 'latérite', 'bleu'] },
  { id: 'general.orb_eyes', section: 'general', label: g.eyes, keywords: ['apparence', 'orbe', 'yeux', 'amandes', 'pilules', 'regard'] },
  { id: 'general.orb_rest', section: 'general', label: g.rest, hint: g.restHint, keywords: ['apparence', 'orbe', 'respiration', 'immobile', 'animation'] },
  { id: 'general.orb_states', section: 'general', label: g.states, hint: g.statesHint, keywords: ['apparence', 'orbe', 'états', 'couleurs', 'écoute', 'parle', 'réfléchit', 'agit', 'aperçu'] },
  { id: 'general.autostart', section: 'general', label: fr.settings.autostart.label, keywords: ['démarrage', 'démarrer', 'session', 'connexion', 'lancement'] },
  { id: 'general.profile', section: 'general', label: g.profile, hint: g.profileHint, keywords: ['ressources', 'performance', 'réactif', 'léger', 'batterie'] },
  { id: 'general.language', section: 'general', label: g.language, hint: g.languageHint, keywords: ['français', 'anglais', 'English', 'langue'] },
  { id: 'general.setup', section: 'general', label: g.setupOpen, hint: g.setupHint, keywords: ['assistant', 'configuration', 'premier lancement', 'bienvenue'] },

  { id: 'models.preset', section: 'models', label: p.preset.title, keywords: ['économique', 'premium', 'local', 'DeepSeek', 'Claude', 'OpenAI', 'Qwen'] },
  { id: 'models.roles', section: 'models', label: p.roles.title, keywords: ['rôle', 'vision', 'image', 'usage courant', 'tâches complexes'] },
  { id: 'models.keys', section: 'models', label: p.keys.title, hint: p.keys.hint, keywords: ['clé', 'clef', 'key', 'API', 'jeton', 'token', 'fournisseur'] },
  { id: 'models.replies', section: 'models', label: p.replies.title, keywords: ['texte', 'voix haute', 'lecture'] },
  { id: 'models.cost', section: 'models', label: p.cost.title, hint: p.cost.capHint, keywords: ['prix', 'budget', 'dépense', 'plafond', 'dollars'] },
  { id: 'models.endpoints', section: 'models', label: p.endpoints.ollama, keywords: ['Ollama', 'DashScope', 'adresse', 'point d’accès', 'avancé'] },
  { id: 'models.custom_providers', section: 'models', label: p.customProviders.title, hint: p.customProviders.hint, keywords: ['compatible', 'adresse', 'avancé'] },
  { id: 'models.local', section: 'models', label: p.local.title, keywords: ['palier', 'hors ligne', 'avancé'] },
  { id: 'models.library', section: 'models', label: p.library.title, hint: p.library.hint, keywords: ['GGUF', 'télécharger', 'hors ligne'] },

  { id: 'voice.voice', section: 'voice', label: v.voice, keywords: ['synthèse', 'parler', 'lecture', 'tester'] },
  { id: 'voice.wake_name', section: 'voice', label: sv.wakeName, hint: sv.wakeLater, keywords: ['Ifa', 'Hé Fa', 'nom', 'éveil', 'appeler'] },
  { id: 'voice.enroll', section: 'voice', label: sv.voiceprint, keywords: ['empreinte vocale', 'reconnaissance', 'réenregistrer', 'micro', 'microphone', 'écoute'] },
  { id: 'voice.mic', section: 'voice', label: sv.mic, keywords: ['micro', 'microphone', 'autorisation', 'permission'] },
  { id: 'voice.pack', section: 'voice', label: v.pack.title, keywords: ['micro', 'microphone', 'écoute', 'télécharger', 'modèle vocal', 'Whisper'] },
  { id: 'voice.earcons', section: 'voice', label: sv.earcons, hint: sv.earconsHint, keywords: ['son', 'bip', 'signal', 'silence'] },

  { id: 'dictation.enabled', section: 'dictation', label: dc.enabled, hint: dc.enabledHint, keywords: ['dicter', 'dictée', 'écrire', 'parler', 'voix', 'texte'] },
  { id: 'dictation.key', section: 'dictation', label: dc.key, hint: dc.keyHint, keywords: ['touche', 'raccourci', 'commande', 'option', 'contrôle', 'clavier'] },
  { id: 'dictation.hands_free', section: 'dictation', label: dc.handsFree, hint: dc.handsFreeHint, keywords: ['deux fois', 'double', 'sans tenir'] },
  { id: 'dictation.lang', section: 'dictation', label: dc.lang, keywords: ['langue', 'français', 'anglais'] },
  { id: 'dictation.model', section: 'dictation', label: dc.model, hint: dc.modelHint, keywords: ['modèle', 'Parakeet', 'Whisper', 'transcription'] },
  { id: 'dictation.default_style', section: 'dictation', label: dc.defaultStyle, hint: dc.stylesHint, keywords: ['style', 'tel quel', 'naturel', 'soigné'] },
  { id: 'dictation.fillers', section: 'dictation', label: dc.fillers, hint: dc.fillersHint, keywords: ['euh', 'hésitations', 'mots de remplissage'] },
  { id: 'dictation.app_styles', section: 'dictation', label: dc.appStyles, hint: dc.appStylesHint, keywords: ['application', 'style', 'terminal', 'mail'] },
  { id: 'dictation.polish', section: 'dictation', label: dc.polish, hint: dc.polishHint, keywords: ['IA', 'nettoyer', 'corriger', 'reprises', 'ponctuation'] },
  { id: 'dictation.where', section: 'dictation', label: dc.privacyOpen, keywords: ['local', 'en ligne', 'confidentialité', 'clé'] },
  { id: 'dictation.mode', section: 'dictation', label: dc.mode, keywords: ['prompt', 'consigne', 'traduire', 'traduction'] },
  { id: 'dictation.dictionary', section: 'dictation', label: dc.dictionaryGroup, hint: dc.dictionaryHint, keywords: ['mots', 'noms', 'orthographe', 'vocabulaire'] },
  { id: 'dictation.replacements', section: 'dictation', label: dc.replacementsGroup, hint: dc.replacementsHint, keywords: ['remplacer', 'corriger', 'mot'] },
  { id: 'dictation.snippets', section: 'dictation', label: dc.snippetsGroup, hint: dc.snippetsHint, keywords: ['extrait', 'signature', 'modèle de texte', 'raccourci texte'] },
  { id: 'dictation.stats', section: 'dictation', label: dc.statsGroup, hint: dc.statsHint, keywords: ['statistiques', 'mots', 'temps gagné', 'série', 'vitesse'] },

  { id: 'transcription.dictation', section: 'transcription', label: st.dictation, hint: st.dictationHint, keywords: ['dicter', 'dictée', 'modèle', 'Parakeet', 'Whisper', 'reconnaissance vocale'] },
  { id: 'transcription.meetings', section: 'transcription', label: st.meetings, hint: st.meetingsHint, keywords: ['réunion', 'enregistrement', 'compte rendu', 'modèle', 'locuteurs'] },
  { id: 'transcription.library', section: 'transcription', label: st.library, hint: st.libraryHint, keywords: ['télécharger', 'modèle', 'Parakeet', 'Canary', 'Nemotron', 'Whisper', 'Moonshine', 'Cohere', 'SenseVoice', 'hors ligne', 'texte en direct'] },
  { id: 'transcription.personal', section: 'transcription', label: st.showPersonal, hint: st.showPersonalHint, keywords: ['licence', 'usage personnel'] },

  { id: 'triggers.text_shortcut', section: 'triggers', label: p.shortcut.title, hint: p.shortcut.hint, keywords: ['clavier', 'touche', 'saisie', 'écrire'] },
  { id: 'triggers.push_to_talk', section: 'triggers', label: v.shortcut, hint: tr.pushToTalkHint, keywords: ['micro', 'microphone', 'écoute', 'touche', 'clavier', 'parler'] },
  { id: 'triggers.zone_shortcut', section: 'triggers', label: fr.zone.shortcut.label, hint: fr.zone.shortcut.hint, keywords: ['capture', 'capture d’écran', 'zone', 'annoter', 'flèche', 'coller', 'image'] },
  { id: 'triggers.hotkeys', section: 'triggers', label: tk.add, hint: tk.hint, keywords: ['raccourci', 'clavier', 'touche', 'action', 'combinaison'] },
  { id: 'triggers.taps', section: 'triggers', label: tt.title, hint: tt.needsMic, keywords: ['tapoter', 'toquer', 'coups', 'geste', 'bureau', 'micro'] },
  { id: 'triggers.taps_sensitivity', section: 'triggers', label: tt.sensitivity, keywords: ['tapotement', 'coups', 'fort', 'faible'] },
  { id: 'triggers.taps_test', section: 'triggers', label: tt.testTitle, hint: tt.testHint, keywords: ['tester', 'calibrer', 'gauche', 'droite', 'apprendre', 'côté'] },
  { id: 'triggers.events', section: 'triggers', label: te.title, hint: te.hint, keywords: ['automatisation', 'déclencheur', 'quand', 'mail', 'ouvrir'] },
  { id: 'triggers.events_folder', section: 'triggers', label: te.folder.title, hint: te.folder.pickHint, keywords: ['dossier', 'fichier', 'surveiller', 'téléchargements', 'nouveau'] },
  { id: 'triggers.events_calendar', section: 'triggers', label: te.calendar.title, keywords: ['agenda', 'calendrier', 'rendez-vous', 'réunion', 'avant'] },

  { id: 'daily.you', section: 'daily', label: d.homeCity, hint: d.homeCityHint, keywords: ['ville', 'météo', 'domicile', 'vous'] },
  { id: 'daily.greeting', section: 'daily', label: d.greeting, keywords: ['bonjour', 'accueil', 'saluer'] },
  { id: 'daily.recap', section: 'daily', label: d.recap.title, keywords: ['résumé', 'matin', 'journée', 'récap'] },
  { id: 'daily.calendar', section: 'daily', label: d.calendar.title, hint: d.calendar.hint, keywords: ['agenda', 'calendrier', 'Google', 'événements', 'rendez-vous'] },
  { id: 'daily.reminders', section: 'daily', label: d.reminders.title, keywords: ['rappel', 'alerte', 'répéter', 'tâche'] },

  { id: 'notifications.channels', section: 'notifications', label: n.title, hint: n.hint, keywords: ['notification', 'message', 'WhatsApp', 'mail', 'canal'] },
  { id: 'notifications.quiet', section: 'notifications', label: n.autoQuiet, hint: n.autoQuietHint, keywords: ['silence', 'réunion', 'plein écran', 'applications'] },
  { id: 'notifications.dnd', section: 'notifications', label: fr.daily.dnd.label, keywords: ['silence', 'pause'] },
  { id: 'notifications.calls_announce', section: 'notifications', label: ca.announce, hint: ca.announceHint, keywords: ['appel', 'téléphone', 'WhatsApp', 'FaceTime', 'sonnerie'] },
  { id: 'notifications.calls_answer', section: 'notifications', label: ca.answer, hint: ca.answerHint, keywords: ['appel', 'décrocher', 'refuser', 'voix'] },

  { id: 'memory.enabled', section: 'memory', label: m.enabled, keywords: ['souvenir', 'se souvenir', 'ouvrir'] },
  { id: 'memory.extraction', section: 'memory', label: m.extraction, keywords: ['souvenir', 'local', 'automatique'] },
  { id: 'memory.summaries', section: 'memory', label: m.dailyAt, keywords: ['résumé', 'soir', 'semaine'] },
  { id: 'memory.storage', section: 'memory', label: m.keepFull, keywords: ['taille', 'alléger', 'anciens', 'stockage'] },
  { id: 'memory.recall', section: 'memory', label: m.autoRecall, hint: m.autoRecallHint, keywords: ['souvenir', 'rappel'] },
  { id: 'memory.activity', section: 'memory', label: m.activity, hint: m.activityHint, keywords: ['temps', 'applications', 'suivi'] },
  { id: 'memory.never', section: 'memory', label: m.neverTitle, hint: m.neverHint, keywords: ['exclure', 'ignorer', 'applications', 'fenêtres'] },
  { id: 'memory.disk', section: 'memory', label: m.pressureTitle, keywords: ['disque', 'espace', 'stockage', 'plein'] },
  { id: 'memory.embedding', section: 'memory', label: m.embedding, keywords: ['sens', 'sémantique', 'recherche', 'modèle'] },

  { id: 'screen.permissions', section: 'screen', label: p.screen.permissions.title, hint: p.screen.permissions.hint, keywords: ['autorisation', 'accessibilité', 'enregistrement de l’écran', 'permission'] },
  { id: 'screen.task_apps', section: 'screen', label: ta.title, hint: ta.hint, keywords: ['Gmail', 'WhatsApp', 'applications', 'mail', 'message', 'tâches'] },
  { id: 'screen.task_voice', section: 'screen', label: ta.voice.title, hint: ta.voice.hint, keywords: ['voix', 'oui', 'confirmer', 'envoi', 'parler'] },
  { id: 'screen.task_banners', section: 'screen', label: ta.banners.title, hint: ta.banners.note, keywords: ['notifications', 'bannières', 'Gmail', 'WhatsApp', 'direct'] },
  { id: 'screen.send_grants', section: 'screen', label: ta.grants.title, hint: ta.grants.hint, keywords: ['envoi', 'automatique', 'autorisation', 'Touch ID', 'révoquer', 'retirer'] },
  { id: 'screen.sites', section: 'screen', label: p.screen.sites.title, hint: p.screen.sites.hint, keywords: ['site', 'web', 'navigateur', 'bloquer'] },
  { id: 'screen.max_steps', section: 'screen', label: p.screen.steps.title, hint: p.screen.steps.hint, keywords: ['étapes', 'limite', 'actions'] },
  { id: 'screen.credentials', section: 'screen', label: p.screen.credentials.title, hint: p.screen.credentials.hint, keywords: ['mot de passe', 'mdp', 'password', 'connexion', 'trousseau', 'login'] },

  { id: 'privacy.sensitive_apps', section: 'privacy', label: p.sensitive.title, hint: p.sensitive.hint, keywords: ['sensible', 'local', 'source', 'confidentiel', 'en ligne'] },
  { id: 'privacy.denied_apps', section: 'privacy', label: p.denied.title, hint: p.denied.hint, keywords: ['bloquer', 'interdire', 'application'] },
  { id: 'privacy.memory_lock', section: 'privacy', label: m.lock, hint: m.lockHint, keywords: ['verrou', 'Touch ID', 'mot de passe', 'biométrie', 'mémoire'] },
  { id: 'privacy.journal', section: 'privacy', label: fr.memory.tabs.legba, hint: fr.settings.privacy.journalHint, keywords: ['Legba', 'journal', 'historique', 'actions', 'audit'] },

  { id: 'modules.builtin', section: 'modules', label: mo.builtin.title, keywords: ['Bô', 'intégré', 'météo', 'musique', 'agenda', 'désactiver'] },
  { id: 'modules.list', section: 'modules', label: mo.installed.title, keywords: ['Bô', 'module', 'extension', 'outil', 'MCP', 'serveur', 'journal'] },
  { id: 'modules.add', section: 'modules', label: mo.add, hint: mo.intro, keywords: ['Bô', 'installer', 'ajouter', 'MCP', 'serveur', 'connecter', 'OAuth', 'extension'] },

  { id: 'about.version', section: 'about', label: fr.settings.about.versionLabel, keywords: ['version', 'mise à jour'] },
  { id: 'about.updates', section: 'about', label: fr.settings.about.updates.label, hint: fr.settings.about.updates.idle, keywords: ['mise à jour', 'nouvelle version', 'installer', 'quoi de neuf'] },
  { id: 'about.demo', section: 'about', label: fr.settings.about.demo.label, hint: fr.settings.about.demo.hint, keywords: ['démo', 'démonstration', 'visite guidée', 'essayer', 'découvrir'] },
  { id: 'about.privacy', section: 'about', label: fr.settings.about.privacy, hint: fr.settings.about.privacyHint, keywords: ['télémétrie', 'données', 'confidentialité'] },
  { id: 'about.licence', section: 'about', label: fr.settings.about.licence, hint: fr.settings.about.licenceValue, keywords: ['licence', 'libre', 'open source'] },
  { id: 'about.links', section: 'about', label: fr.settings.about.links, hint: fr.settings.about.supportHint, keywords: ['site', 'code source', 'GitHub', 'soutenir', 'don', 'café'] },
  { id: 'about.credits', section: 'about', label: fr.settings.about.credits, hint: fr.settings.about.creditsHint, keywords: ['crédits', 'attributions', 'licences', 'modèles', 'composants', 'open source'] },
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
