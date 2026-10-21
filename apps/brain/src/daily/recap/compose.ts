import type { Recap, RecapEntry } from '@ifa/protocol';
import { speakTemplate, spokenText } from '../../legba/speech.js';
import { sanitizeSender } from '../notices.js';
import {
  RECAP_AUTOMATIONS_FR,
  RECAP_COUNT_FR,
  RECAP_ENTRY_FR,
  RECAP_INTRO_FR,
  RECAP_LATE_REMINDERS_FR,
  RECAP_MORE_FR,
  RECAP_NOTHING_FR,
  RECAP_OVERDUE_TASKS_FR,
  RECAP_TODAY_REMINDERS_FR,
  RECAP_WEATHER_FR,
  type SpokenCategory,
} from '../phrases.fr.js';
import { cleanText } from '../repo.js';
import { senderKey, type MuteRule, type TriagedItem } from './triage.js';

/** Protocol caps (`recapSchema`). */
export const RECAP_ENTRIES_MAX = 100;
const SPOKEN_MAX = 2000;
const PLACE_MAX = 80;

const SPOKEN_EACH: ReadonlySet<string> = new Set(['client', 'quote', 'invoice', 'proposal', 'awaiting_reply', 'urgent'] satisfies SpokenCategory[]);

const cut = (s: string, max: number) => Array.from(cleanText(s)).slice(0, max).join('');
const capitalised = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

/** Important first; within each group the sources' order. At most `RECAP_ENTRIES_MAX`. */
function ordered(items: TriagedItem[]): TriagedItem[] {
  return [...items.filter((i) => i.important), ...items.filter((i) => !i.important)].slice(0, RECAP_ENTRIES_MAX);
}

/**
 * Panel entries (source text kept for display only), the items they show (`shown`, same order) and the spoken recap,
 * built only from the templates of `phrases.fr.ts`: counts, category words, a name-shaped sender, the weather's numbers and the owner's place.
 * Unavailable sources are not spoken; their statuses go to `Recap.sources`.
 */
export function composeRecap(
  triaged: TriagedItem[],
  cfg: { maxSpoken: number; firstName: string | null },
): { entries: RecapEntry[]; spoken: string; shown: TriagedItem[] } {
  const items = ordered(triaged);
  const entries = items.map(
    (i, n): RecapEntry => ({
      id: `e${n + 1}`,
      sourceId: cut(i.sourceId, 64),
      category: i.category,
      title: cut(i.subject ?? i.text, 200),
      from: i.from === null ? null : cut(i.from, 80),
      at: i.at,
      detail: i.text ? cut(i.text, 600) : null,
    }),
  );

  const important = items.filter((i) => i.important);
  const count = (f: (i: TriagedItem) => boolean) => important.filter(f).length;
  const lateReminders = count((i) => i.category === 'reminder' && i.late === true);
  const todayReminders = count((i) => i.category === 'reminder' && i.late !== true);
  const overdueTasks = count((i) => i.category === 'task' && i.automation === undefined);
  const each = important.filter((i) => SPOKEN_EACH.has(i.category));
  const maxSpoken = Math.max(0, Math.floor(cfg.maxSpoken));
  const told = each.slice(0, maxSpoken);

  const parts = [RECAP_INTRO_FR(sanitizeSender(cfg.firstName))];
  if (important.length === 0) parts.push(RECAP_NOTHING_FR);
  else {
    parts.push(RECAP_COUNT_FR(important.length));
    if (lateReminders) parts.push(RECAP_LATE_REMINDERS_FR(lateReminders));
    if (todayReminders) parts.push(RECAP_TODAY_REMINDERS_FR(todayReminders));
    if (overdueTasks) parts.push(RECAP_OVERDUE_TASKS_FR(overdueTasks));
    if (told.length) parts.push(`${capitalised(told.map((i) => RECAP_ENTRY_FR[i.category as SpokenCategory](sanitizeSender(i.from))).join(', '))}.`);
    if (each.length > told.length) parts.push(RECAP_MORE_FR(each.length - told.length));
  }
  // Counts only: a run's title and result are shown, never spoken here.
  const automations = RECAP_AUTOMATIONS_FR(items.filter((i) => i.automation === 'done').length, items.filter((i) => i.automation === 'waiting_owner').length);
  if (automations) parts.push(automations);
  // The only external text spoken as is: the place the owner asked for, with Ifa's sky label and the numbers.
  const w = items.find((i) => i.category === 'weather' && i.weather)?.weather;
  if (w) parts.push(RECAP_WEATHER_FR(cut(w.place, PLACE_MAX), w.min, w.max, w.sky));
  return { entries, spoken: speakTemplate(spokenText(parts.join(' '), SPOKEN_MAX)).text, shown: items };
}

/** The last entry the recap spoke one by one (`composeRecap` puts them first). */
export function lastSpokenEntry(recap: Pick<Recap, 'entries'>, maxSpoken: number): RecapEntry | null {
  return recap.entries.filter((e) => SPOKEN_EACH.has(e.category)).slice(0, Math.max(0, Math.floor(maxSpoken))).at(-1) ?? null;
}

/**
 * Mute rule for an entry. Default: its sender (on any source), else its category on its source. `sender` without a
 * sender: null.
 */
export function entryRule(entry: RecapEntry, mute: 'sender' | 'category' | 'source' | null): MuteRule | null {
  const key = entry.from ? senderKey(entry.from) : '';
  const none: MuteRule = { source: null, senderKey: null, category: null };
  switch (mute) {
    case 'sender':
      return key ? { ...none, senderKey: key } : null;
    case 'category':
      return { ...none, category: entry.category };
    case 'source':
      return { ...none, source: entry.sourceId };
    case null:
      return key ? { ...none, senderKey: key } : { ...none, source: entry.sourceId, category: entry.category };
  }
}
