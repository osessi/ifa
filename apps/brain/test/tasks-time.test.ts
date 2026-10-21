import { describe, expect, it } from 'vitest';
import { parseListTime, startOfDay } from '../src/tasks/time.js';

const PARIS = 'Europe/Paris';
const COTONOU = 'Africa/Porto-Novo';
/** Local wall time in a zone, as `YYYY-MM-DD HH:mm`. */
const local = (at: number, timeZone: string) =>
  new Intl.DateTimeFormat('sv-SE', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }).format(at);
// Wednesday 21 October 2026, 14:30 in Cotonou (UTC+1).
const NOW = new Date('2026-10-21T13:30:00Z');
const at = (text: string, now = NOW, tz = COTONOU) => {
  const r = parseListTime(text, now, tz);
  return r && { when: local(r.at, tz), precision: r.precision };
};

describe('parseListTime', () => {
  it('parses_french_list_times', () => {
    expect(at('10:42')).toEqual({ when: '2026-10-21 10:42', precision: 'minute' });
    expect(at('10 h 42')).toEqual({ when: '2026-10-21 10:42', precision: 'minute' });
    expect(at('9h05')).toEqual({ when: '2026-10-21 09:05', precision: 'minute' });
    expect(at('Hier')).toEqual({ when: '2026-10-20 00:00', precision: 'day' });
    expect(at('lundi')).toEqual({ when: '2026-10-19 00:00', precision: 'day' });
    expect(at('jeu.')).toEqual({ when: '2026-10-15 00:00', precision: 'day' });
    expect(at('21 oct.')).toEqual({ when: '2026-10-21 00:00', precision: 'day' });
    expect(at('3 févr.')).toEqual({ when: '2026-02-03 00:00', precision: 'day' });
    expect(at('5 août')).toEqual({ when: '2026-08-05 00:00', precision: 'day' });
    expect(at('21/10/2026')).toEqual({ when: '2026-10-21 00:00', precision: 'day' });
    expect(at('02/03/26')).toEqual({ when: '2026-03-02 00:00', precision: 'day' });
    expect(at('2026-10-01')).toEqual({ when: '2026-10-01 00:00', precision: 'day' });
  });

  it('parses_english_list_times', () => {
    expect(at('10:42 AM')).toEqual({ when: '2026-10-21 10:42', precision: 'minute' });
    // Chrome writes a narrow no-break space before AM/PM.
    expect(at('1:05 PM')).toEqual({ when: '2026-10-21 13:05', precision: 'minute' });
    expect(at('12:10 AM')).toEqual({ when: '2026-10-21 00:10', precision: 'minute' });
    expect(at('Yesterday')).toEqual({ when: '2026-10-20 00:00', precision: 'day' });
    expect(at('Monday')).toEqual({ when: '2026-10-19 00:00', precision: 'day' });
    expect(at('Oct 21')).toEqual({ when: '2026-10-21 00:00', precision: 'day' });
    expect(at('Sep 30')).toEqual({ when: '2026-09-30 00:00', precision: 'day' });
    // US order when the day cannot be a month.
    expect(at('10/14/26')).toEqual({ when: '2026-10-14 00:00', precision: 'day' });
  });

  it('list_time_edges', () => {
    // « Hier » read at 00:05: the day before, not 24 hours before.
    const justAfterMidnight = new Date('2026-10-20T23:05:00Z'); // 00:05 on 21 Oct in Cotonou
    expect(at('Hier', justAfterMidnight)).toEqual({ when: '2026-10-20 00:00', precision: 'day' });
    // « 28 déc. » read on 2 January: last year.
    const newYear = new Date('2027-01-02T08:00:00Z');
    expect(at('28 déc.', newYear)).toEqual({ when: '2026-12-28 00:00', precision: 'day' });
    expect(at('Dec 28', newYear)).toEqual({ when: '2026-12-28 00:00', precision: 'day' });
    // Weekday equal to today: 7 days ago.
    expect(at('mercredi')).toEqual({ when: '2026-10-14 00:00', precision: 'day' });
    expect(at('Wednesday')).toEqual({ when: '2026-10-14 00:00', precision: 'day' });
    // DST day in Paris (25 Oct 2026, 03:00 -> 02:00): wall times stay right.
    const dst = new Date('2026-10-25T15:00:00Z');
    expect(at('10:42', dst, PARIS)).toEqual({ when: '2026-10-25 10:42', precision: 'minute' });
    expect(parseListTime('10:42', dst, PARIS)!.at).toBe(Date.parse('2026-10-25T09:42:00Z'));
    expect(at('Hier', dst, PARIS)).toEqual({ when: '2026-10-24 00:00', precision: 'day' });
    // Never in the future.
    for (const t of ['23:59', '11:59 PM', '22 oct.', 'Oct 30', '30/10/2026', '2026-12-01', '25/12/26']) {
      const r = parseListTime(t, NOW, COTONOU);
      if (r) expect(r.at, t).toBeLessThanOrEqual(NOW.getTime());
    }
    // A time a little ahead (clock skew) is now; far ahead is the day before.
    expect(parseListTime('14:32', NOW, COTONOU)!.at).toBe(NOW.getTime());
    expect(at('23:59')).toEqual({ when: '2026-10-20 23:59', precision: 'minute' });
    // Anything else.
    for (const t of ['', 'Awa', '25:00', '10:61', '31/02/2026', '13 h', 'mars', '42 oct.', 'Réunion à 10:42', '2026-13-01']) {
      expect(parseListTime(t, NOW, COTONOU), t).toBeNull();
    }
  });
});

describe('day boundaries', () => {
  it('midnight_dst_zone_keeps_the_day', () => {
    // Santiago springs forward at midnight (6 Sep 2026, 00:00 -> 01:00): that day has no 00:00.
    const SANTIAGO = 'America/Santiago';
    const now = new Date('2026-09-07T15:00:00Z');
    expect(at('Hier', now, SANTIAGO)).toEqual({ when: '2026-09-06 01:00', precision: 'day' });
    expect(at('6 sept.', now, SANTIAGO)).toEqual({ when: '2026-09-06 01:00', precision: 'day' });
    expect(local(startOfDay(Date.parse('2026-09-06T18:00:00Z'), SANTIAGO), SANTIAGO)).toBe('2026-09-06 01:00');
  });
});
