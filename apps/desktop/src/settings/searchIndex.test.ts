import { describe, expect, it } from 'vitest';
import { SECTIONS } from './sections';
import { fold, searchSettings, SETTINGS_INDEX, type SettingEntry } from './searchIndex';

const entry = (id: string, label: string, extra: Partial<SettingEntry> = {}): SettingEntry => ({
  id,
  section: 'models',
  label,
  ...extra,
});

describe('settings search', () => {
  it('search_accent_and_case_insensitive', () => {
    expect(fold('Clé d’API')).toBe("cle d'api");
    const ids = searchSettings('cle api').map((e) => e.id);
    expect(ids[0]).toBe('models.keys');
    expect(searchSettings('CLÉ').map((e) => e.id)).toContain('models.keys');
    // Synonyms are searched too.
    expect(searchSettings('jeton').map((e) => e.id)).toContain('models.keys');
    expect(searchSettings('micro').some((e) => e.section === 'voice')).toBe(true);
  });

  it('search_understands_everyday_french', () => {
    const cases: [string, string][] = [
      ['clef', 'models.keys'],
      ['les clés', 'models.keys'],
      ['api key', 'models.keys'],
      ['microphone', 'voice.pack'],
      ['le micro', 'voice.pack'],
      ['permissions', 'screen.permissions'],
      ['mots de passe', 'screen.credentials'],
      ['password', 'screen.credentials'],
      ['coûts', 'models.cost'],
      ['raccourcis clavier', 'triggers.text_shortcut'],
      ['démarrer', 'general.autostart'],
    ];
    for (const [query, id] of cases) expect(searchSettings(query).map((e) => e.id), query).toContain(id);
    // A query of stop words alone finds nothing.
    expect(searchSettings('le de la')).toEqual([]);
  });

  it('search_ranks_label_first', () => {
    const index = [
      entry('models.hint', 'Autre chose', { hint: 'Une clé quelque part' }),
      entry('models.kw', 'Coffre', { keywords: ['clé'] }),
      entry('models.longer', 'Clé de secours longue'),
      entry('models.label', 'Clé'),
    ];
    expect(searchSettings('cle', index).map((e) => e.id)).toEqual(['models.label', 'models.longer', 'models.kw', 'models.hint']);
  });

  it('every query word must prefix-match a word', () => {
    const index = [entry('models.a', 'Clé d’API'), entry('models.b', 'Clé du coffre')];
    expect(searchSettings('cle ap', index).map((e) => e.id)).toEqual(['models.a']);
    // A word is matched by its start, not its middle.
    expect(searchSettings('pi', index)).toEqual([]);
    expect(searchSettings('   ', index)).toEqual([]);
  });

  it('search_limit', () => {
    const index = Array.from({ length: 20 }, (_, i) => entry(`models.e${i}`, `Réglage ${i}`));
    expect(searchSettings('reglage', index)).toHaveLength(8);
    expect(searchSettings('reglage', index, 3).map((e) => e.id)).toEqual(['models.e0', 'models.e1', 'models.e2']);
  });
});

describe('settings index', () => {
  it('ids are unique anchors prefixed by their section', () => {
    const ids = SETTINGS_INDEX.map((e) => e.id);
    expect(new Set(ids).size).toBe(ids.length);
    for (const e of SETTINGS_INDEX) {
      expect(e.id).toMatch(/^[a-z]+\.[a-z0-9_]{1,40}$/);
      expect(e.id.split('.')[0]).toBe(e.section);
      expect(e.label.trim()).not.toBe('');
    }
  });

  it('every_section_has_entries', () => {
    // Daily and Notifications arrive with step 6, Bô with step 9: their entries join at merge.
    const awaitingMerge = ['daily', 'notifications', 'modules'];
    for (const s of SECTIONS) {
      const count = SETTINGS_INDEX.filter((e) => e.section === s.id).length;
      if (awaitingMerge.includes(s.id)) expect(count, s.id).toBe(0);
      else expect(count, s.id).toBeGreaterThan(0);
    }
  });

  it('sections follow the sidebar order', () => {
    expect(SECTIONS.map((s) => `${s.group}:${s.id}`)).toEqual([
      'ifa:general',
      'ifa:models',
      'ifa:voice',
      'ifa:triggers',
      'everyday:daily',
      'everyday:notifications',
      'everyday:memory',
      'access:screen',
      'access:privacy',
      'access:modules',
      'app:about',
    ]);
  });
});
