import type { ScreenAction } from '@ifa/protocol';

/** French texts of screen control (bubble and agent); code stays in English. */
export const SCREEN_FR = {
  suspicious_confirm: 'Contenu suspect à l’écran, continuer ?',
  /** Local-only screen (WhatsApp…) and only an online vision model. */
  local_only_refused:
    'Cet écran contient des données qui ne quittent pas le Mac, et aucun modèle de vision local n’est configuré. ' +
    'Choisissez un modèle de vision local, ou changez le réglage de cette source dans Réglages › Confidentialité.',
} as const;

/** Bubble summary of a screen action; typed text is never shown, only its length. */
export function screenActionSummaryFr(action: ScreenAction, target: string | null): string {
  const on = target ? ` « ${target} »` : '';
  switch (action.kind) {
    case 'click':
      return `Cliquer sur${on || ' un point de l’écran'}`;
    case 'type':
      return `Taper un texte de ${Array.from(action.text).length} caractères${target ? ` dans${on}` : ''}`;
    case 'key':
      return `Appuyer sur ${action.keys}`;
    case 'scroll':
      return `Faire défiler${on}`;
    case 'drag':
      return `Glisser${on}`;
    case 'wait':
      return 'Attendre';
  }
}
