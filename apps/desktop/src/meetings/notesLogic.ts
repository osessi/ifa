import type { MeetingLine, MeetingNote } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';

const t = fr.meetings;

/** « Vous », « Ifa », the name the owner gave, else « Intervenant 2 ». */
export function speakerName(id: string, speakers: MeetingNote['speakers']): string {
  if (id === 'me') return t.note.me;
  if (id === 'ifa') return t.note.ifa;
  const named = speakers.find((s) => s.id === id)?.name;
  return named ?? fmt(t.note.other, { n: id.slice(1) });
}

/** Only the others' voices can be renamed (the brain keeps « Vous » and « Ifa »). */
export const renamable = (id: string) => /^p\d+$/.test(id);

/**
 * The transcript as shown: Ifa's own words appear once. The microphone hears Ifa through the
 * speakers while the computer's sound carries it too, so an Ifa line overlapping an earlier one is
 * the same passage twice.
 */
export function visibleLines(lines: readonly MeetingLine[]): MeetingLine[] {
  const shown: MeetingLine[] = [];
  let ifaUntil = -1;
  for (const l of [...lines].sort((a, b) => a.start - b.start)) {
    if (l.speaker === 'ifa') {
      if (l.start < ifaUntil) {
        ifaUntil = Math.max(ifaUntil, l.end);
        continue;
      }
      ifaUntil = l.end;
    }
    shown.push(l);
  }
  return shown;
}

/** Time into the meeting: « 4:07 », « 1:02:09 ». */
export function clock(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  const [h, m, r] = [Math.floor(s / 3600), Math.floor((s % 3600) / 60), s % 60];
  const two = (n: number) => String(n).padStart(2, '0');
  return h > 0 ? `${h}:${two(m)}:${two(r)}` : `${m}:${two(r)}`;
}

/** Whole minutes, at least one. */
export const minutes = (seconds: number) => Math.max(1, Math.round(seconds / 60));

const dateFmt = new Intl.DateTimeFormat('fr-FR', { dateStyle: 'medium', timeStyle: 'short' });
export const meetingDate = (ms: number) => dateFmt.format(ms);

/** The title, or « Réunion du 13 oct. 2026, 10:00 ». */
export const meetingTitle = (title: string | null, startedAt: number) => title ?? fmt(t.untitled, { date: meetingDate(startedAt) });

/** What the banner over the note says about the computer's sound (`null`: it was recorded). */
export function systemBanner(state: MeetingNote['systemState']): 'refused' | 'unsupported' | null {
  return state === 'refused' || state === 'unsupported' ? state : null;
}

/** « Tout ajouter » is offered while at least one action item is not in the panel yet. */
export const canAddAll = (tasks: MeetingNote['tasks']) => tasks.some((x) => x.taskId === null);
