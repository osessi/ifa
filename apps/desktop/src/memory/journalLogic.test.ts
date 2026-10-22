import type { AuditRow } from '@ifa/protocol';
import { describe, expect, it } from 'vitest';
import { journalBadge, journalLabel, journalMatches, journalTone, journalTrigger } from './journalLogic';

const row = (r: Partial<AuditRow>): AuditRow => ({
  id: 1,
  ts: 0,
  actor: 'agent',
  action: 'tool.decision',
  tool: null,
  trigger: null,
  outcome: null,
  risk: null,
  ...r,
});

describe('Legba journal', () => {
  it('journal_labels', () => {
    expect(journalLabel(row({ outcome: 'approved' }))).toBe('Action confirmée');
    expect(journalLabel(row({ outcome: 'refused' }))).toBe('Action refusée');
    expect(journalLabel(row({ outcome: 'denied' }))).toBe('Action bloquée par Legba');
    expect(journalLabel(row({ action: 'tool.result', outcome: 'ok' }))).toBe('Action effectuée');
    expect(journalLabel(row({ action: 'tool.request' }))).toBe('Confirmation demandée');
    expect(journalLabel(row({ action: 'agent.ask', actor: 'user' }))).toBe('Demande');
    // A known action with an outcome it has no wording for keeps the action's own wording.
    expect(journalLabel(row({ outcome: 'later' }))).toBe('Décision de Legba');
    expect(journalTrigger('voice')).toBe('voix');
    expect(journalTrigger('cron')).toBe('cron');
  });

  it('prototype_keys_never_reach_the_tables', () => {
    for (const action of ['__proto__', 'constructor', 'toString', 'hasOwnProperty']) {
      for (const outcome of ['toString', 'name', '__proto__', null]) {
        expect(journalLabel(row({ action, outcome }))).toBe(action);
      }
    }
    expect(journalTrigger('__proto__')).toBe('__proto__');
    expect(journalBadge(row({ outcome: 'constructor' }))).toBeNull();
  });

  it('unknown_action_plain', () => {
    expect(journalLabel(row({ action: 'module.weird<b>x</b>', outcome: 'approved' }))).toBe('module.weird<b>x</b>');
  });

  it('filters by outcome', () => {
    const rows = [
      row({ id: 1, outcome: 'approved' }),
      row({ id: 2, outcome: 'refused' }),
      row({ id: 3, outcome: 'timeout' }),
      row({ id: 4, outcome: 'denied' }),
      row({ id: 5, action: 'tool.result', outcome: 'denied' }),
      row({ id: 6, action: 'settings.set' }),
    ];
    const ids = (f: Parameters<typeof journalMatches>[1]) => rows.filter((r) => journalMatches(r, f)).map((r) => r.id);
    expect(ids('all')).toEqual([1, 2, 3, 4, 5, 6]);
    expect(ids('approved')).toEqual([1]);
    expect(ids('refused')).toEqual([2, 3]);
    expect(ids('blocked')).toEqual([4, 5]);
    expect(journalTone(rows[0])).toBe('ok');
    expect(journalTone(rows[3])).toBe('danger');
    expect(journalTone(rows[5])).toBeNull();
  });
});
