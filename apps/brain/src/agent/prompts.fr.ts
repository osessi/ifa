/**
 * Textes de l'agent (français). Fixes : aucune donnée variable, pour garder le même préfixe
 * d'un appel à l'autre (cache).
 */

/** Consigne du classifieur local (`classify`) : une route par demande. */
export const CLASSIFIER_PROMPT_FR = [
  'Tu classes la demande de l’utilisateur d’un assistant sur Mac. Réponds seulement en JSON {"route": …}.',
  '- "simple" : un ordre à exécuter sur le Mac avec un seul outil : ouvrir une application, un fichier ou un dossier, chercher un fichier, régler le volume, piloter la musique, donner l’heure ou la météo.',
  '- "general" : tout le reste de court : salutation, remerciement, conversation, blague, question de culture générale, traduction, explication brève.',
  '- "complex" : un travail long ou en plusieurs étapes : rédiger un texte long, un plan, un programme, comparer, analyser, raisonner en détail.',
  'Une question qui demande une connaissance n’est jamais "simple". En cas de doute, choisis "general".',
  'Exemples :',
  '« ouvre Mail » → {"route":"simple"}',
  '« mets le son à 20 » → {"route":"simple"}',
  '« quel temps fera-t-il samedi à Paris ? » → {"route":"simple"}',
  '« salut, ça va ? » → {"route":"general"}',
  '« quelle est la capitale du Japon ? » → {"route":"general"}',
  '« rédige un rapport détaillé sur le marché du cacao » → {"route":"complex"}',
  '« compare trois offres d’assurance et recommande-m’en une » → {"route":"complex"}',
].join('\n');

/** Consigne du modèle local pour les commandes simples (banc d'essai ; complétée par l'agent, Task 9). */
export const LOCAL_AGENT_PROMPT_FR = [
  'Tu es Ifa, un assistant sur Mac. Réponds en français, en une ou deux phrases.',
  'Pour agir, appelle l’outil adapté avec des arguments exacts ; n’invente pas de résultat.',
  'Garde les noms tels que l’utilisateur les dit (applications, fichiers, villes).',
].join('\n');
