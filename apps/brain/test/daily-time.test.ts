import type { Recurrence } from '@ifa/protocol';
import { describe, expect, it } from 'vitest';
import { adoptTimeZone, epochToLocal, latestOccurrenceAtOrBefore, localToEpoch, nextOccurrence, parseWhen } from '../src/daily/time.js';

const PARIS = 'Europe/Paris';
const NY = 'America/New_York';
const PN = 'Africa/Porto-Novo';
const MIN = 60_000;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;
const utc = (iso: string) => Date.parse(`${iso}Z`);

const local = (ms: number | null, tz: string) => (ms === null ? null : epochToLocal(ms, tz));
const daily: Recurrence = { freq: 'daily', interval: 1 };

describe('localToEpoch / epochToLocal', () => {
  it('converts plain times in each zone', () => {
    expect(localToEpoch('2026-01-15T09:00', PARIS)).toBe(utc('2026-01-15T08:00'));
    expect(localToEpoch('2026-07-15T09:00', PARIS)).toBe(utc('2026-07-15T07:00'));
    expect(localToEpoch('2026-07-15T09:00', NY)).toBe(utc('2026-07-15T13:00'));
    expect(localToEpoch('2026-03-29T02:30', PN)).toBe(utc('2026-03-29T01:30'));
    expect(epochToLocal(utc('2026-10-25T00:30'), PARIS)).toBe('2026-10-25T02:30');
    expect(epochToLocal(utc('2026-10-25T23:59'), PN)).toBe('2026-10-26T00:59');
  });

  it('dst_gap_shifts_forward', () => {
    const ms = localToEpoch('2026-03-29T02:30', PARIS);
    expect(epochToLocal(ms, PARIS)).toBe('2026-03-29T03:00');
    expect(ms).toBe(utc('2026-03-29T01:00'));
    expect(epochToLocal(localToEpoch('2026-03-08T02:15', NY), NY)).toBe('2026-03-08T03:00');
  });

  it('dst_overlap_takes_earlier', () => {
    expect(localToEpoch('2026-10-25T02:30', PARIS)).toBe(utc('2026-10-25T00:30'));
    expect(localToEpoch('2026-11-01T01:30', NY)).toBe(utc('2026-11-01T05:30'));
  });

  it('rejects malformed or impossible local times', () => {
    for (const bad of ['2026-02-30T10:00', '2026-13-01T10:00', '2026-01-01T24:00', '2026-01-01 10:00', '2026-01-01T10:00:00']) {
      expect(() => localToEpoch(bad, PARIS)).toThrow(RangeError);
    }
    expect(() => localToEpoch('2026-01-01T10:00', 'Not/AZone')).toThrow(RangeError);
  });
});

describe('nextOccurrence', () => {
  it('weekly_mo_we_fr', () => {
    const r: Recurrence = { freq: 'weekly', interval: 1, byWeekday: ['mo', 'we', 'fr'] };
    // 2026-10-19 is a Monday.
    const after = localToEpoch('2026-10-21T10:00', PARIS);
    expect(local(nextOccurrence(r, '2026-10-19T09:00', after, PARIS), PARIS)).toBe('2026-10-23T09:00');
    const sat = localToEpoch('2026-10-24T12:00', PARIS);
    expect(local(nextOccurrence(r, '2026-10-19T09:00', sat, PARIS), PARIS)).toBe('2026-10-26T09:00');
  });

  it('weekly on a weekday missing from the anchor week starts the following match', () => {
    const r: Recurrence = { freq: 'weekly', interval: 2, byWeekday: ['tu'] };
    // Anchor Wednesday 2026-10-21: the first Tuesday on or after it is in the next anchor-aligned slot (2 weeks).
    const first = nextOccurrence(r, '2026-10-21T08:00', localToEpoch('2026-10-21T07:00', PARIS), PARIS);
    expect(local(first, PARIS)).toBe('2026-11-03T08:00');
    expect(local(nextOccurrence(r, '2026-10-21T08:00', first!, PARIS), PARIS)).toBe('2026-11-17T08:00');
  });

  it('daily keeps the wall-clock time across DST in Paris', () => {
    const spring = nextOccurrence(daily, '2026-03-20T08:00', utc('2026-03-29T00:00'), PARIS);
    expect(spring).toBe(utc('2026-03-29T06:00'));
    const autumn = nextOccurrence(daily, '2026-10-20T08:00', utc('2026-10-25T00:00'), PARIS);
    expect(autumn).toBe(utc('2026-10-25T07:00'));
  });

  it('daily at a gap time fires at the first valid minute that day only', () => {
    const r = nextOccurrence(daily, '2026-03-27T02:30', utc('2026-03-28T23:00'), PARIS);
    expect(local(r, PARIS)).toBe('2026-03-29T03:00');
    expect(local(nextOccurrence(daily, '2026-03-27T02:30', r!, PARIS), PARIS)).toBe('2026-03-30T02:30');
  });

  it('daily in a zone without DST stays at the same UTC time', () => {
    const r = nextOccurrence(daily, '2026-03-01T08:00', utc('2026-03-29T12:00'), PN);
    expect(r).toBe(utc('2026-03-30T07:00'));
  });

  it('returns the anchor itself when after is before it, and is strictly after', () => {
    const anchorMs = localToEpoch('2026-10-22T15:00', PARIS);
    expect(nextOccurrence(daily, '2026-10-22T15:00', anchorMs - 1, PARIS)).toBe(anchorMs);
    expect(nextOccurrence(daily, '2026-10-22T15:00', anchorMs, PARIS)).toBe(anchorMs + DAY);
  });

  it('daily with an interval', () => {
    const r: Recurrence = { freq: 'daily', interval: 3 };
    const after = localToEpoch('2026-10-22T10:00', PARIS);
    expect(local(nextOccurrence(r, '2026-10-01T09:00', after, PARIS), PARIS)).toBe('2026-10-25T09:00');
  });

  it('monthly_31_clamps_to_last_day', () => {
    const r: Recurrence = { freq: 'monthly', interval: 1 };
    const feb = nextOccurrence(r, '2026-10-31T09:00', localToEpoch('2027-01-31T10:00', PARIS), PARIS);
    expect(local(feb, PARIS)).toBe('2027-02-28T09:00');
    // The clamp does not stick: March goes back to the 31st.
    expect(local(nextOccurrence(r, '2026-10-31T09:00', feb!, PARIS), PARIS)).toBe('2027-03-31T09:00');
    expect(local(nextOccurrence(r, '2026-10-31T09:00', localToEpoch('2026-11-01T00:00', PARIS), PARIS), PARIS)).toBe(
      '2026-11-30T09:00',
    );
    // Leap year February.
    expect(local(nextOccurrence(r, '2027-10-30T09:00', localToEpoch('2028-01-31T00:00', PARIS), PARIS), PARIS)).toBe(
      '2028-02-29T09:00',
    );
  });

  it('yearly on Feb 29 falls on Feb 28 in common years', () => {
    const r: Recurrence = { freq: 'yearly', interval: 1 };
    const y27 = nextOccurrence(r, '2028-02-29T10:00', localToEpoch('2029-01-01T00:00', PN), PN);
    expect(local(y27, PN)).toBe('2029-02-28T10:00');
    expect(local(nextOccurrence(r, '2028-02-29T10:00', localToEpoch('2031-06-01T00:00', PN), PN), PN)).toBe(
      '2032-02-29T10:00',
    );
  });

  it('recurring_follows_current_zone', () => {
    const after = utc('2026-10-22T00:00');
    expect(local(nextOccurrence(daily, '2026-10-20T08:00', after, NY), NY)).toBe('2026-10-22T08:00');
    expect(nextOccurrence(daily, '2026-10-20T08:00', after, NY)).toBe(utc('2026-10-22T12:00'));
  });

  it('until_stops_recurrence', () => {
    const until = localToEpoch('2026-10-24T08:00', PARIS);
    const r: Recurrence = { freq: 'daily', interval: 1, until };
    expect(nextOccurrence(r, '2026-10-20T08:00', until - 1, PARIS)).toBe(until);
    expect(nextOccurrence(r, '2026-10-20T08:00', until, PARIS)).toBeNull();
    expect(nextOccurrence(r, '2026-10-20T08:00', until + 10 * DAY, PARIS)).toBeNull();
  });

  it('stays fast far from the anchor', () => {
    const r: Recurrence = { freq: 'weekly', interval: 1, byWeekday: ['su'] };
    const t = performance.now();
    expect(local(nextOccurrence(r, '2000-01-02T09:00', localToEpoch('2030-06-03T00:00', PARIS), PARIS), PARIS)).toBe(
      '2030-06-09T09:00',
    );
    expect(performance.now() - t).toBeLessThan(50);
  });
});

describe('latestOccurrenceAtOrBefore', () => {
  it('latest_occurrence_collapses', () => {
    // Daily 08:00 anchored three days ago, now is 07:00 today: three missed, yesterday's is the latest.
    const now = localToEpoch('2026-10-21T07:00', PARIS);
    expect(local(latestOccurrenceAtOrBefore(daily, '2026-10-18T08:00', now, PARIS), PARIS)).toBe('2026-10-20T08:00');
    const at = localToEpoch('2026-10-21T08:00', PARIS);
    expect(latestOccurrenceAtOrBefore(daily, '2026-10-18T08:00', at, PARIS)).toBe(at);
  });

  it('is null before the anchor and capped by until', () => {
    const anchor = localToEpoch('2026-10-18T08:00', PARIS);
    expect(latestOccurrenceAtOrBefore(daily, '2026-10-18T08:00', anchor - 1, PARIS)).toBeNull();
    const r: Recurrence = { freq: 'daily', interval: 1, until: anchor + DAY };
    expect(latestOccurrenceAtOrBefore(r, '2026-10-18T08:00', anchor + 30 * DAY, PARIS)).toBe(anchor + DAY);
  });

  it('collapses weekly and monthly too', () => {
    const w: Recurrence = { freq: 'weekly', interval: 1, byWeekday: ['mo', 'fr'] };
    const now = localToEpoch('2026-10-29T12:00', PARIS); // Thursday
    expect(local(latestOccurrenceAtOrBefore(w, '2026-10-01T09:00', now, PARIS), PARIS)).toBe('2026-10-26T09:00');
    const m: Recurrence = { freq: 'monthly', interval: 1 };
    expect(local(latestOccurrenceAtOrBefore(m, '2026-01-31T09:00', now, PARIS), PARIS)).toBe('2026-09-30T09:00');
  });
});

describe('parseWhen', () => {
  const now = new Date(utc('2026-10-21T10:00'));

  it('accepts a future local time', () => {
    expect(parseWhen({ at: '2026-10-22T15:00' }, now, PARIS)).toEqual({
      ok: true,
      ms: utc('2026-10-22T13:00'),
      local: '2026-10-22T15:00',
    });
    expect(parseWhen({ at: '2027-03-28T02:30' }, now, PARIS)).toMatchObject({ ok: true, local: '2027-03-28T03:00' });
  });

  it('parse_when_rejects_past_and_far', () => {
    // now is 12:00 in Paris: up to 60 s before is not past, more than 60 s is.
    expect(parseWhen({ at: '2026-10-21T12:00' }, now, PARIS).ok).toBe(true);
    expect(parseWhen({ at: '2026-10-21T11:59' }, now, PARIS).ok).toBe(true);
    expect(parseWhen({ at: '2026-10-21T11:58' }, now, PARIS)).toEqual({ ok: false, code: 'past' });
    expect(parseWhen({ at: '2031-10-21T11:00' }, now, PARIS).ok).toBe(true);
    expect(parseWhen({ at: '2031-10-21T13:00' }, now, PARIS)).toEqual({ ok: false, code: 'too_far' });
  });

  it('parse_when_invalid_format', () => {
    for (const at of ['demain 15h', '2026-10-22T15:00:00', '2026-10-22T15:00Z', '2026-02-30T10:00', '2026-10-22T25:00', '']) {
      expect(parseWhen({ at }, now, PARIS)).toEqual({ ok: false, code: 'invalid' });
    }
    expect(parseWhen({ at: '2026-10-22T15:00' }, now, 'Not/AZone')).toEqual({ ok: false, code: 'invalid' });
  });
});

describe('recurrence guard', () => {
  it('invalid_recurrence_throws_instead_of_looping', () => {
    const bad: Recurrence[] = [
      { freq: 'daily', interval: 0 },
      { freq: 'weekly', interval: 1, byWeekday: [] },
      { freq: 'weekly', interval: 1 } as Recurrence,
    ];
    for (const r of bad) {
      expect(() => nextOccurrence(r, '2026-01-05T09:00', utc('2026-01-06T00:00'), PARIS)).toThrow(RangeError);
      expect(() => latestOccurrenceAtOrBefore(r, '2026-01-05T09:00', utc('2026-01-06T00:00'), PARIS)).toThrow(RangeError);
    }
  });
});

describe('adoptTimeZone', () => {
  it('sets_the_process_zone_and_refuses_unknown_ones', () => {
    const before = process.env.TZ;
    try {
      expect(adoptTimeZone('Asia/Tokyo')).toBe(true);
      expect(Intl.DateTimeFormat().resolvedOptions().timeZone).toBe('Asia/Tokyo');
      expect(adoptTimeZone('Mars/Olympus_Mons')).toBe(false);
      expect(process.env.TZ).toBe('Asia/Tokyo');
    } finally {
      if (before === undefined) delete process.env.TZ;
      else process.env.TZ = before;
    }
  });
});
