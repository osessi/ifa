import type { EpisodeRecord, FactRecord, MemoryPressure } from '@ifa/protocol';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  confidenceLabel,
  confirmDialogKey,
  createRelockTimer,
  dateInputValue,
  factPatch,
  forgetConfirmText,
  groupByDay,
  localDayRanges,
  parseDateInput,
  parseIntIn,
  periodDay,
  plain,
  pressureLines,
  storageGrowth,
  validityLabel,
} from './memoryLogic';

const TZ = 'Europe/Paris';
// Wednesday 21 October 2026, 14:00 in Paris.
const NOW = Date.UTC(2026, 9, 21, 12);
const H = 3_600_000;
const DAY = 24 * H;

function episode(id: string, ts: number): EpisodeRecord {
  return {
    kind: 'episode',
    id,
    ts,
    endedAt: ts + 1000,
    source: 'conversation',
    title: id,
    content: id,
    importance: 0.5,
    effectiveImportance: 0.5,
    pinned: false,
    localOnly: false,
    tainted: false,
    extraction: 'done',
    conversationId: null,
    compacted: false,
  };
}

function fact(over: Partial<FactRecord> = {}): FactRecord {
  return {
    kind: 'fact',
    id: 'f1',
    subjectId: 's',
    subjectName: 'Awa',
    predicate: 'works_at',
    objectId: null,
    objectName: 'Sonatel',
    value: null,
    statement: 'Awa travaille chez Sonatel',
    level: 'semantic',
    exclusive: true,
    validFrom: null,
    validTo: null,
    recordedAt: NOW,
    status: 'active',
    confidence: 0.9,
    importance: 0.5,
    effectiveImportance: 0.5,
    pinned: false,
    userEdited: false,
    localOnly: false,
    tainted: false,
    sourceEpisodeIds: [],
    ...over,
  };
}

describe('memoryLogic', () => {
  it('group_by_day_labels', () => {
    // 23:30 UTC on the 20th is already the 21st in Paris.
    const groups = groupByDay(
      [episode('a', NOW), episode('b', Date.UTC(2026, 9, 20, 23, 30)), episode('c', NOW - DAY), episode('d', Date.UTC(2026, 9, 13, 9)), episode('e', Date.UTC(2025, 11, 31, 9))],
      TZ,
      NOW,
    );
    expect(groups.map((g) => [g.day, g.label, g.items.map((i) => i.id)])).toEqual([
      ['2026-10-21', 'Aujourd’hui', ['a', 'b']],
      ['2026-10-20', 'Hier', ['c']],
      ['2026-10-13', 'mardi 13 octobre', ['d']],
      ['2025-12-31', 'mercredi 31 décembre 2025', ['e']],
    ]);
  });

  it('validity_labels', () => {
    expect(validityLabel(fact({ validFrom: Date.UTC(2026, 2, 10) }), TZ)).toBe('depuis mars 2026');
    expect(validityLabel(fact({ validFrom: Date.UTC(2025, 0, 5), validTo: Date.UTC(2026, 2, 1, 12) }), TZ)).toBe('de janvier 2025 à mars 2026');
    expect(validityLabel(fact({ validTo: Date.UTC(2026, 2, 1, 12) }), TZ)).toBe('jusqu’en mars 2026');
    expect(validityLabel(fact(), TZ)).toBe('');
  });

  it('confidence_labels', () => {
    expect(confidenceLabel(0.8)).toBe('sûr');
    expect(confidenceLabel(0.95)).toBe('sûr');
    expect(confidenceLabel(0.5)).toBe('probable');
    expect(confidenceLabel(0.79)).toBe('probable');
    expect(confidenceLabel(0.49)).toBe('incertain');
  });

  it('fact_patch_only_changed_fields', () => {
    const before = fact({ validFrom: 1000 });
    expect(factPatch(before, { statement: ' Awa travaille chez Sonatel ', validFrom: 1000, validTo: null })).toBeNull();
    expect(factPatch(before, { statement: 'Awa travaille chez Orange', validFrom: 1000, validTo: null })).toEqual({
      kind: 'fact',
      id: 'f1',
      patch: { statement: 'Awa travaille chez Orange' },
    });
    expect(factPatch(before, { statement: 'Awa travaille chez Sonatel', validFrom: null, validTo: 5000 })).toEqual({
      kind: 'fact',
      id: 'f1',
      patch: { validFrom: null, validTo: 5000 },
    });
    // An emptied statement is not a change (the field is required).
    expect(factPatch(before, { statement: '   ', validFrom: 1000, validTo: null })).toBeNull();
    // Over the protocol's 300 characters: refused, not sent.
    expect(factPatch(before, { statement: 'x'.repeat(301), validFrom: 1000, validTo: null })).toBeNull();
  });

  it('forget_confirm_text', () => {
    expect(forgetConfirmText({ episodes: 1 })).toBe('Supprimer définitivement 1 souvenir ? Cette action est irréversible.');
    expect(forgetConfirmText({ facts: 2, entities: 1 })).toBe(
      'Supprimer définitivement 2 faits et 1 personne ou sujet ? Cette action est irréversible.',
    );
    expect(forgetConfirmText({ episodes: 3, summaries: 1, activityDays: 1 })).toBe(
      'Supprimer définitivement 3 souvenirs, 1 résumé et l’activité d’1 jour ? Cette action est irréversible.',
    );
    expect(forgetConfirmText({})).toBe('Supprimer définitivement ? Cette action est irréversible.');
  });

  it('plain_text_strips_bidi_and_invisible_controls', () => {
    expect(plain('a‮b⁦c​d﻿e\u0007f')).toBe('abcdef');
    expect(plain('ligne 1\nligne 2\tfin')).toBe('ligne 1\nligne 2\tfin');
    expect(plain('<a href="x">lien</a>')).toBe('<a href="x">lien</a>');
  });

  it('plain_text_strips_soft_hyphen_fillers_and_tag_characters', () => {
    expect(plain('a\u00ADb\u115Fc\u1160d\u3164e\uFFA0f\u034Fg\u180Eh\uFFF9i')).toBe('abcdefghi');
    // Invisible tag characters (ASCII smuggling): astral, U+E0000 to U+E007F.
    expect(plain('ok\u{E0001}\u{E0069}\u{E0067}\u{E006E}\u{E007F}!')).toBe('ok!');
    // Neighbouring astral characters stay.
    expect(plain('\u{1F600}\u{E0100}')).toBe('\u{1F600}\u{E0100}');
  });

  it('period_day_never_throws_on_a_malformed_date', () => {
    expect(periodDay('2026-10-21')).toBe('21 octobre');
    for (const bad of ['', 'demain', '2026-13-45', '2026-10-21T99']) expect(periodDay(bad)).toBe('date inconnue');
  });

  it('confirm_dialog_keys_never_confirm_with_enter', () => {
    expect(confirmDialogKey('Escape', false)).toBe('cancel');
    expect(confirmDialogKey('Escape', true)).toBe('cancel');
    expect(confirmDialogKey('Enter', true)).toBe('block');
    // On « Annuler », Enter and Space keep the button's own action: cancel.
    expect(confirmDialogKey('Enter', false)).toBeNull();
    expect(confirmDialogKey(' ', false)).toBeNull();
    expect(confirmDialogKey('Tab', true)).toBeNull();
  });

  it('storage_growth_over_30_and_90_days', () => {
    const history = [
      { day: '2026-07-20', bytes: 1_000 },
      { day: '2026-09-21', bytes: 4_000 },
      { day: '2026-09-22', bytes: 4_500 },
      { day: '2026-10-21', bytes: 10_000 },
    ];
    expect(storageGrowth(history, 30, '2026-10-21')).toBe(6_000);
    expect(storageGrowth(history, 90, '2026-10-21')).toBe(9_000);
    expect(storageGrowth([], 30, '2026-10-21')).toBeNull();
    expect(storageGrowth([{ day: '2026-10-21', bytes: 10 }], 30, '2026-10-21')).toBeNull();
  });

  it('int_fields_are_bounded', () => {
    expect(parseIntIn('365', 30, 3650)).toBe(365);
    expect(parseIntIn(' 30 ', 30, 3650)).toBe(30);
    expect(parseIntIn('29', 30, 3650)).toBeNull();
    expect(parseIntIn('3651', 30, 3650)).toBeNull();
    expect(parseIntIn('12.5', 7, 3650)).toBeNull();
    expect(parseIntIn('', 7, 3650)).toBeNull();
  });

  it('date_inputs_round_trip_in_local_time', () => {
    const ms = parseDateInput('2026-03-10');
    expect(ms).toBe(new Date(2026, 2, 10).getTime());
    expect(dateInputValue(ms)).toBe('2026-03-10');
    expect(parseDateInput('')).toBeNull();
    expect(parseDateInput('2026-13-01')).toBeNull();
    expect(dateInputValue(null)).toBe('');
  });

  it('local_day_ranges_are_contiguous', () => {
    const now = new Date(2026, 9, 21, 15);
    const days = localDayRanges(now, 3);
    expect(days.map((d) => d.day)).toEqual(['2026-10-21', '2026-10-20', '2026-10-19']);
    expect(days[0]!.from).toBe(new Date(2026, 9, 21).getTime());
    expect(days[0]!.to).toBe(new Date(2026, 9, 22).getTime());
    expect(days[1]!.to).toBe(days[0]!.from);
    expect(days[2]!.to).toBe(days[1]!.from);
  });

  it('pressure_lines_cover_every_state', () => {
    const base: MemoryPressure = { state: 'critical', reason: 'disk', freeDiskBytes: 3e9, dbBytes: 2e8, minFreeBytes: 5e9, maxDbBytes: null };
    expect(pressureLines(base)).toEqual(['Le disque est presque plein : il reste 3 Go de libre.', 'Libère de la place pour qu’Ifa continue à apprendre.']);
    expect(pressureLines({ ...base, state: 'stalled' })[1]).toMatch(/ne peut plus libérer de place/);
    expect(pressureLines({ ...base, state: 'condensing' })[1]).toMatch(/raccourcit/);
    expect(pressureLines({ ...base, state: 'relieved', reason: null })).toEqual(['Il y a de nouveau assez de place : la mémoire reprend normalement.']);
    expect(pressureLines({ ...base, reason: 'database', dbBytes: 2e9, maxDbBytes: 1e9 })[0]).toBe('La mémoire d’Ifa dépasse la taille prévue : 2 Go sur 1 Go.');
  });
});

describe('relock timer', () => {
  afterEach(() => vi.useRealTimers());

  it('relocks_after_the_idle_window_each_success_extends_it', () => {
    vi.useFakeTimers();
    const onLock = vi.fn();
    const timer = createRelockTimer(5 * 60_000, onLock);
    timer.touch();
    vi.advanceTimersByTime(5 * 60_000 - 1000);
    timer.touch();
    vi.advanceTimersByTime(5 * 60_000 - 1000);
    expect(onLock).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1000);
    expect(onLock).toHaveBeenCalledTimes(1);
    // Stopped: never fires.
    timer.touch();
    timer.stop();
    vi.advanceTimersByTime(10 * 60_000);
    expect(onLock).toHaveBeenCalledTimes(1);
  });
});
