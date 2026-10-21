import { describe, expect, it } from 'vitest';
import { resolveWhen, splitWhen } from '../src/memory/dates.js';

const HOUR = 3_600_000;
const PN = 'Africa/Porto-Novo'; // UTC+1 all year
const PARIS = 'Europe/Paris'; // UTC+2 until 2026-10-25, then UTC+1

/** Epoch ms of a local wall-clock time given the zone's UTC offset in hours. */
const at = (offset: number, y: number, m: number, d: number, h = 0) => Date.UTC(y, m - 1, d, h) - offset * HOUR;

// Tuesday 2026-10-20 15:00 local.
const NOW_PN = new Date(at(1, 2026, 10, 20, 15));
const NOW_PARIS = new Date(at(2, 2026, 10, 20, 15));

const range = (text: string, now = NOW_PN, tz = PN) => {
  const r = resolveWhen(text, now, tz);
  return r && { from: r.from, to: r.to };
};
const day = (offset: number, y: number, m: number, d: number) => ({
  from: at(offset, y, m, d),
  to: at(offset, y, m, d) + 24 * HOUR,
});

describe('resolveWhen', () => {
  it('relative_days', () => {
    expect(range('il y a deux jours')).toEqual(day(1, 2026, 10, 18));
    expect(range('hier')).toEqual(day(1, 2026, 10, 19));
    expect(range('il y a 2 jours', NOW_PARIS, PARIS)).toEqual(day(2, 2026, 10, 18));
    expect(range('Hier', NOW_PARIS, PARIS)).toEqual(day(2, 2026, 10, 19));
    expect(range("aujourd'hui")).toEqual(day(1, 2026, 10, 20));
    expect(range('avant-hier')).toEqual(day(1, 2026, 10, 18));
    expect(range('the day before yesterday')).toEqual(day(1, 2026, 10, 18));
  });

  it('weekday_never_today', () => {
    for (const [now, tz, off] of [[NOW_PN, PN, 1], [NOW_PARIS, PARIS, 2]] as const) {
      expect(range('mardi', now, tz)).toEqual(day(off, 2026, 10, 13));
      expect(range('lundi', now, tz)).toEqual(day(off, 2026, 10, 19));
      expect(range('mardi dernier', now, tz)).toEqual(day(off, 2026, 10, 13));
      expect(range('mardi prochain', now, tz)).toBeNull();
      expect(range('next friday', now, tz)).toBeNull();
    }
    expect(range('depuis lundi')).toEqual({ from: at(1, 2026, 10, 19), to: NOW_PN.getTime() });
    expect(range('since sunday')).toEqual({ from: at(1, 2026, 10, 18), to: NOW_PN.getTime() });
  });

  it('last_week_across_month', () => {
    const now = new Date(at(1, 2026, 11, 2, 10)); // Monday
    expect(range('la semaine dernière', now)).toEqual({ from: at(1, 2026, 10, 26), to: at(1, 2026, 11, 2) });
    expect(range('cette semaine', now)).toEqual({ from: at(1, 2026, 11, 2), to: at(1, 2026, 11, 9) });
    expect(range('il y a trois semaines', NOW_PN)).toEqual({ from: at(1, 2026, 9, 28), to: at(1, 2026, 10, 5) });
  });

  it('last_month_across_year', () => {
    const now = new Date(at(1, 2027, 1, 5, 9));
    expect(range('le mois dernier', now)).toEqual({ from: at(1, 2026, 12, 1), to: at(1, 2027, 1, 1) });
    expect(range('le mois dernier', new Date(at(1, 2027, 1, 5, 9)), PARIS)).toEqual({
      from: at(1, 2026, 12, 1),
      to: at(1, 2027, 1, 1),
    });
    expect(range('ce mois-ci', now)).toEqual({ from: at(1, 2027, 1, 1), to: at(1, 2027, 2, 1) });
    expect(range('il y a 2 mois', now)).toEqual({ from: at(1, 2026, 11, 1), to: at(1, 2026, 12, 1) });
    expect(range("l'année dernière", now)).toEqual({ from: at(1, 2026, 1, 1), to: at(1, 2027, 1, 1) });
    expect(range('cette année', now)).toEqual({ from: at(1, 2027, 1, 1), to: at(1, 2028, 1, 1) });
  });

  it('dst_day_length', () => {
    const now = new Date(at(1, 2026, 10, 26, 12));
    const r = range('hier', now, PARIS)!;
    expect(r).toEqual({ from: at(2, 2026, 10, 25), to: at(1, 2026, 10, 26) });
    expect(r.to - r.from).toBe(25 * HOUR);
    const spring = range('yesterday', new Date(at(2, 2027, 3, 29, 0) + 30 * 60_000), PARIS)!; // 00:30 local
    expect(spring).toEqual({ from: at(1, 2027, 3, 28), to: at(2, 2027, 3, 29) });
    expect(spring.to - spring.from).toBe(23 * HOUR);
  });

  it('english_phrases', () => {
    expect(range('two weeks ago')).toEqual({ from: at(1, 2026, 10, 5), to: at(1, 2026, 10, 12) });
    expect(range('last tuesday')).toEqual(day(1, 2026, 10, 13));
    expect(range('this morning')).toEqual({ from: at(1, 2026, 10, 20, 6), to: at(1, 2026, 10, 20, 12) });
    expect(range('last month')).toEqual({ from: at(1, 2026, 9, 1), to: at(1, 2026, 10, 1) });
    expect(range('yesterday')).toEqual(day(1, 2026, 10, 19));
  });

  it('parts_of_day', () => {
    expect(range('hier soir')).toEqual({ from: at(1, 2026, 10, 19, 18), to: at(1, 2026, 10, 20) });
    expect(range('cet après-midi')).toEqual({ from: at(1, 2026, 10, 20, 12), to: at(1, 2026, 10, 20, 18) });
    expect(range('ce soir')).toEqual({ from: at(1, 2026, 10, 20, 18), to: at(1, 2026, 10, 21) });
    expect(range('cette nuit')).toEqual({ from: at(1, 2026, 10, 19, 22), to: at(1, 2026, 10, 20, 6) });
    expect(range('last night')).toEqual({ from: at(1, 2026, 10, 19, 22), to: at(1, 2026, 10, 20, 6) });
  });

  it('calendar_dates', () => {
    expect(range('en mars')).toEqual({ from: at(1, 2026, 3, 1), to: at(1, 2026, 4, 1) });
    expect(range('in december')).toEqual({ from: at(1, 2025, 12, 1), to: at(1, 2026, 1, 1) });
    expect(range('en 2025')).toEqual({ from: at(1, 2025, 1, 1), to: at(1, 2026, 1, 1) });
    expect(range('en 2027')).toBeNull();
    expect(range('le 3 mars')).toEqual(day(1, 2026, 3, 3));
    expect(range('le 1er décembre')).toEqual(day(1, 2025, 12, 1));
    expect(range('march 3')).toEqual(day(1, 2026, 3, 3));
    expect(range('2026-10-19')).toEqual(day(1, 2026, 10, 19));
    expect(range('19/10/2026')).toEqual(day(1, 2026, 10, 19));
    expect(range('31/02/2026')).toBeNull();
    expect(range('2026-12-01')).toBeNull();
  });

  it('no_phrase_returns_null', () => {
    expect(resolveWhen('Facture mars 2026.pdf', NOW_PN, PN)).toBeNull();
    expect(resolveWhen('mardi gras', NOW_PN, PN)?.matched).toBe('mardi'); // a weekday is a phrase
    expect(resolveWhen('the hierarchy', NOW_PN, PN)).toBeNull();
    expect(resolveWhen('', NOW_PN, PN)).toBeNull();
  });

  it('reports the matched text as written', () => {
    expect(resolveWhen('Ce que j’ai fait LA SEMAINE DERNIÈRE ?', NOW_PN, PN)?.matched).toBe('LA SEMAINE DERNIÈRE');
  });
});

describe('splitWhen', () => {
  it('split_removes_phrase', () => {
    const { rest, range: r } = splitWhen('quand ai-je parlé de Awa la semaine dernière', NOW_PN, PN);
    expect(rest).toBe('quand ai-je parlé de Awa');
    expect(r).toEqual({ from: at(1, 2026, 10, 12), to: at(1, 2026, 10, 19) });
  });

  it('keeps the query when there is no phrase', () => {
    expect(splitWhen('Facture mars 2026.pdf', NOW_PN, PN)).toEqual({ rest: 'Facture mars 2026.pdf', range: null });
    expect(splitWhen('réunion mardi prochain', NOW_PN, PN)).toEqual({ rest: 'réunion mardi prochain', range: null });
  });
});
