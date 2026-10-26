import { describe, expect, it } from 'vitest';
import { labelText } from './labels';

describe('labelText', () => {
  const base = { importance: 0.5, pinned: false, localOnly: false, firstAt: 0, lastAt: 0 };
  it('label_text_for_beads_and_items', () => {
    expect(labelText({ ...base, id: 'summary:d1', kind: 'summary', subkind: 'day', label: '2026-10-13' }, 2026)).toBe('mardi 13');
    expect(labelText({ ...base, id: 'summary:w1', kind: 'summary', subkind: 'week', label: '2026-10-12' }, 2026, '2026-10')).toBe('semaine du 12');
    expect(labelText({ ...base, id: 'summary:w2', kind: 'summary', subkind: 'week', label: '2026-03-09' }, 2026, '2026-10')).toBe('semaine du 9 mars');
    expect(labelText({ id: 'month:2026-10', kind: 'month', label: '2026-10', firstAt: 0, lastAt: 0, weeks: [], synthetic: true }, 2026)).toBe('octobre');
    expect(labelText({ id: 'month:2025-10', kind: 'month', label: '2025-10', firstAt: 0, lastAt: 0, weeks: [], synthetic: true }, 2026)).toBe('octobre 2025');
    expect(labelText({ ...base, id: 'entity:a', kind: 'entity', subkind: 'person', label: 'Awa‮ evil' }, 2026)).toBe('Awa evil');
    expect(labelText({ ...base, id: 'episode:a', kind: 'episode', subkind: 'conversation', label: 'x'.repeat(100) }, 2026)).toHaveLength(49);
  });
});
