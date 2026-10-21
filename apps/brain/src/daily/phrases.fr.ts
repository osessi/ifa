// French phrases Ifa speaks or shows for reminders and notices. Every spoken phrase is a template over
// fields Ifa checked (a safe title, a cleaned sender, a known source label); external text is never read.

export const REMINDER_SPOKEN_FR = (title: string) => `Rappel : ${title}.`;
export const REMINDER_GENERIC_FR = 'Vous avez un rappel ; je l’affiche.';
const plural = (n: number, word: string) => `${n} ${word}${n > 1 ? 's' : ''}`;
/** « 1 minute », « 5 minutes », « 1 heure », « 1 heure 30 », « 2 heures ». */
const DURATION_FR = (min: number) => {
  const h = Math.floor(min / 60);
  const m = min % 60;
  if (h === 0) return plural(m, 'minute');
  return m === 0 ? plural(h, 'heure') : `${plural(h, 'heure')} ${m}`;
};
export const PREALERT_SPOKEN_FR = (title: string, min: number) => `Dans ${DURATION_FR(min)} : ${title}.`;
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
