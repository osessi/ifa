import type { EntityRecord, EpisodeRecord, FactRecord, SummaryRecord } from '@ifa/protocol';
import { describe, expect, it } from 'vitest';
import { dayModel, editableFields, entityPatch, episodePatch, forgetTarget, nodeModel, periodModel } from './inspectorLogic';

const TZ = 'UTC';
const at = (iso: string) => Date.parse(iso);

const episode = (id: string, ts: number, title: string, extra: Partial<EpisodeRecord> = {}): EpisodeRecord => ({
  kind: 'episode',
  id,
  ts,
  endedAt: ts + 60_000,
  source: 'conversation',
  title,
  content: `Contenu de ${title}`,
  importance: 0.5,
  effectiveImportance: 0.5,
  pinned: false,
  localOnly: false,
  tainted: false,
  extraction: 'done',
  conversationId: null,
  compacted: false,
  ...extra,
});

const entity = (id: string, name: string, entityKind: EntityRecord['entityKind']): EntityRecord => ({
  kind: 'entity',
  id,
  entityKind,
  name,
  aliases: [],
  firstSeenAt: at('2026-10-01T09:00:00Z'),
  lastSeenAt: at('2026-10-14T09:00:00Z'),
  mentionCount: 3,
  importance: 0.5,
  effectiveImportance: 0.5,
  pinned: false,
  localOnly: false,
});

const summary = (id: string, period: 'day' | 'week', start: string, end: string, content: string): SummaryRecord => ({
  kind: 'summary',
  id,
  period,
  periodStart: start,
  periodEnd: end,
  content,
  stats: { conversations: 3, newFacts: 2, activity: [{ app: 'Mail', minutes: 40 }, { app: 'Notes', minutes: 5 }] },
  localOnly: false,
  model: null,
  createdAt: 0,
});

const fact = (id: string, extra: Partial<FactRecord> = {}): FactRecord => ({
  kind: 'fact',
  id,
  subjectId: 'awa',
  subjectName: 'Awa',
  predicate: 'works_at',
  objectId: null,
  objectName: null,
  value: 'Cotonou',
  statement: 'Awa travaille à Cotonou',
  level: 'semantic',
  exclusive: false,
  validFrom: null,
  validTo: null,
  recordedAt: 0,
  status: 'active',
  confidence: 0.9,
  importance: 0.5,
  effectiveImportance: 0.5,
  pinned: false,
  userEdited: false,
  localOnly: false,
  tainted: false,
  sourceEpisodeIds: [],
  ...extra,
});

describe('inspector models', () => {
  it('day_model_lists_what_happened', () => {
    const m = dayModel(
      {
        key: '2026-10-13',
        summary: summary('d14', 'day', '2026-10-13', '2026-10-13', 'Une journée chargée.'),
        episodes: [
          episode('c', at('2026-10-13T17:30:00Z'), 'Facture envoyée'),
          episode('a', at('2026-10-13T09:05:00Z'), 'Appel avec Awa'),
          episode('b', at('2026-10-13T14:05:00Z'), 'Note sur le projet'),
        ],
        entities: [entity('awa', 'Awa', 'person'), entity('fc', 'Facture client', 'topic')],
      },
      TZ,
      2026,
    );
    expect(m.title).toBe('Mardi 13 octobre');
    expect(m.summary).toBe('Une journée chargée.');
    expect(m.moments.map((x) => [x.id, x.time, x.title])).toEqual([
      ['episode:a', '09:05', 'Appel avec Awa'],
      ['episode:b', '14:05', 'Note sur le projet'],
      ['episode:c', '17:30', 'Facture envoyée'],
    ]);
    expect(m.people).toEqual([{ id: 'entity:awa', name: 'Awa' }]);
    expect(m.topics).toEqual([{ id: 'entity:fc', name: 'Facture client' }]);
    expect(m.stats).toEqual({ conversations: 3, newFacts: 2, activity: 45 });
  });

  it('day_without_summary_still_lists_moments', () => {
    const m = dayModel({ key: '2025-03-09', summary: null, episodes: [episode('x', at('2025-03-09T08:00:00Z'), 'Réveil‮')], entities: [] }, TZ, 2026);
    expect(m.title).toBe('Dimanche 9 mars 2025');
    expect(m.summary).toBeNull();
    expect(m.stats).toBeNull();
    expect(m.moments).toEqual([{ id: 'episode:x', time: '08:00', title: 'Réveil' }]);
  });

  it('period_model_month_lists_weeks', () => {
    const m = periodModel(
      {
        kind: 'month',
        start: '2026-10',
        summary: null,
        weeks: [
          summary('w12', 'week', '2026-10-12', '2026-10-18', 'Semaine de factures.'),
          summary('w05', 'week', '2026-10-05', '2026-10-11', 'Semaine calme.'),
        ],
      },
      {
        days: [],
        entities: [
          ...['a', 'b', 'c', 'd', 'e', 'f'].map((k, i) => ({ id: `entity:${k}`, name: k.toUpperCase(), kind: 'person' as const, mentions: i })),
          { id: 'entity:t', name: 'Facture client', kind: 'topic', mentions: 2 },
        ],
      },
      2026,
    );
    expect(m.title).toBe('Octobre 2026');
    expect(m.summary).toBeNull();
    expect(m.weeks).toEqual([
      { id: 'summary:w05', title: 'Semaine du 5 octobre', summary: 'Semaine calme.' },
      { id: 'summary:w12', title: 'Semaine du 12 octobre', summary: 'Semaine de factures.' },
    ]);
    expect(m.people.map((p) => p.name)).toEqual(['F', 'E', 'D', 'C', 'B']);
    expect(m.topics.map((p) => p.name)).toEqual(['Facture client']);

    const w = periodModel(
      { kind: 'week', start: '2026-10-12', summary: summary('w12', 'week', '2026-10-12', '2026-10-18', 'Factures.'), weeks: [] },
      { days: [{ id: 'summary:d14', key: '2026-10-14' }, { id: '2026-10-13', key: '2026-10-13' }], entities: [] },
      2026,
    );
    expect(w.title).toBe('Semaine du 12 octobre');
    expect(w.summary).toBe('Factures.');
    expect(w.days).toEqual([
      { id: '2026-10-13', title: 'Mardi 13 octobre' },
      { id: 'summary:d14', title: 'Mercredi 14 octobre' },
    ]);
  });

  it('node_badges', () => {
    const ep = nodeModel(
      { record: episode('e', at('2026-10-14T09:05:00Z'), 'Appel', { localOnly: true, pinned: true }), facts: [fact('f1', { tainted: true })], episodes: [], entities: [entity('awa', 'Awa', 'person')] },
      TZ,
      2026,
    );
    expect(ep.badges).toEqual(['pinned', 'localOnly']);
    expect(ep.facts[0]!.badges).toEqual(['external']);
    expect(ep.facts[0]!.confidence).toBe('sûr');
    expect(ep.related).toEqual([{ id: 'entity:awa', label: 'Awa', kind: 'entity' }]);

    const tainted = nodeModel({ record: episode('t', 0, 'Page web', { tainted: true }), facts: [], episodes: [], entities: [] }, TZ, 2026);
    expect(tainted.badges).toEqual(['external']);

    const awa = nodeModel(
      {
        record: entity('awa', 'Awa', 'person'),
        facts: [],
        episodes: [episode('old', at('2026-10-13T08:00:00Z'), 'Hier'), episode('new', at('2026-10-14T10:00:00Z'), 'Aujourd’hui')],
        entities: [entity('awa', 'Awa', 'person'), entity('jc', 'Jean-Christophe Dupont', 'person')],
      },
      TZ,
      2026,
    );
    expect(awa.kindLabel).toBe('personne');
    expect(awa.momentsByDay.map((d) => [d.title, d.moments.map((x) => x.id)])).toEqual([
      ['Mercredi 14 octobre', ['episode:new']],
      ['Mardi 13 octobre', ['episode:old']],
    ]);
    expect(awa.related).toEqual([{ id: 'entity:jc', label: 'Jean-Christophe Dupont', kind: 'entity' }]);
  });

  it('summary_and_month_read_only', () => {
    expect(editableFields('summary')).toEqual([]);
    expect(editableFields('month')).toEqual([]);
    expect(editableFields('fact')).toEqual(['statement', 'validity']);
    expect(editableFields('entity')).toEqual(['name', 'kind', 'aliases']);
    expect(editableFields('episode')).toEqual(['title', 'importance']);
  });

  it('month_and_mention_not_deletable', () => {
    expect(forgetTarget({ kind: 'month', id: 'month:2026-10' })).toBeNull();
    expect(forgetTarget({ kind: 'mention', id: 'mention:e:n', factId: null })).toBeNull();
    expect(forgetTarget({ kind: 'co_mention', id: 'co_mention:a:b', factId: null })).toBeNull();
    expect(forgetTarget({ kind: 'summarizes', id: 'summarizes:s:e', factId: null })).toBeNull();
    expect(forgetTarget({ kind: 'fact', id: 'fact:f1', factId: 'f1' })).toEqual({ kind: 'fact', id: 'f1' });
    expect(forgetTarget({ kind: 'fact', id: 'f2' })).toEqual({ kind: 'fact', id: 'f2' });
    expect(forgetTarget({ kind: 'entity', id: 'entity:awa' })).toEqual({ kind: 'entity', id: 'awa' });
    expect(forgetTarget({ kind: 'summary', id: 'summary:d14' })).toEqual({ kind: 'summary', id: 'd14' });
  });

  it('patches_hold_only_changed_fields', () => {
    const awa = entity('awa', 'Awa', 'person');
    expect(entityPatch(awa, { name: ' Awa ', kind: 'person', aliases: '' })).toBeNull();
    expect(entityPatch(awa, { name: 'Awa K.', kind: 'person', aliases: 'Awa, A. K.' })).toEqual({
      kind: 'entity',
      id: 'awa',
      patch: { name: 'Awa K.', aliases: ['Awa', 'A. K.'] },
    });
    const ep = episode('e', 0, 'Appel');
    expect(episodePatch(ep, { title: 'Appel', importance: 0.5 })).toBeNull();
    expect(episodePatch(ep, { title: '', importance: 0.9 })).toEqual({ kind: 'episode', id: 'e', patch: { importance: 0.9 } });
  });
});
