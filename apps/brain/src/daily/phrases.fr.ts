// French phrases Ifa speaks or shows for reminders and notices. Every spoken phrase is a template over
// fields Ifa checked (a safe title, a cleaned sender, a known source label); external text is never read.

export const REMINDER_SPOKEN_FR = (title: string) => `Rappel : ${title}.`;
export const REMINDER_GENERIC_FR = 'Vous avez un rappel ; je l’affiche.';
export const PREALERT_SPOKEN_FR = (title: string, min: number) => `Dans ${min} minutes : ${title}.`;
/** Spoken with `listenAfter`: the owner may answer « c’est fait » without the wake word. */
export const FOLLOWUP_SPOKEN_FR = (title: string) => `${title} : c’est fait ?`;
export const FOLLOWUP_GENERIC_FR = 'Votre rappel : c’est fait ?';
export const NOTICE_SPOKEN_FR = (sourceLabel: string, sender: string | null) =>
  sender ? `Message important de ${sender} sur ${sourceLabel}.` : `Message important sur ${sourceLabel}.`;
export const LATE_PREFIX_FR = 'En retard :';
/** One card and one phrase for a burst (after a long sleep or a long quiet moment). */
export const BURST_TITLE_FR = (n: number) => `${n} alertes en attente`;
export const BURST_SPOKEN_FR = (n: number) => `Vous avez ${n} alertes en attente ; je les affiche.`;

export const SOURCE_LABELS_FR: Readonly<Record<string, string>> = {
  calendar: 'Calendrier',
  gmail: 'Gmail',
  ifa: 'Ifa',
  mail: 'Mail',
  messages: 'Messages',
  whatsapp: 'WhatsApp',
};
