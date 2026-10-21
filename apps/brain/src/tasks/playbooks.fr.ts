import type { CatalogId } from './catalog.js';

/**
 * Trusted per-app hints, written by Ifa: added to the trusted header of a step whose screen shows
 * that app (never to the system prompt, which keeps the same bytes). How to use the app, nothing more.
 */
export const PLAYBOOKS_FR: Record<CatalogId, string> = {
  gmail:
    'Gmail : pour trouver un message, clique dans la zone « Rechercher dans les messages » et tape la recherche. ' +
    'N’utilise jamais les raccourcis clavier à une lettre ; clique sur les boutons. Ouvre un message en cliquant sur sa ligne. ' +
    'Pour répondre, clique sur « Répondre ». Pour un nouveau message, tape les destinataires et l’objet chacun dans son champ.',
  whatsapp:
    'WhatsApp : pour trouver une discussion, tape le nom dans la zone de recherche des discussions, puis clique sur la bonne. ' +
    'Écris dans la zone de message en bas, puis envoie avec le bouton « Envoyer » ou la touche Entrée.',
  google_calendar_web:
    'Google Agenda : lis les événements dans la vue Planning (agenda). Ne crée, ne modifie et ne supprime ' +
    'jamais un événement si l’utilisateur ne l’a pas demandé.',
  youtube:
    'YouTube : pour chercher, tape dans la zone « Rechercher » puis Entrée ; clique sur une vidéo des résultats pour la lire. ' +
    'La touche k met en pause ou relance. Pour le texte d’une vidéo : « Plus » sous la vidéo, puis « Afficher la transcription ».',
};
