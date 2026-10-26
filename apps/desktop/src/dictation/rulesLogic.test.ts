import { describe, expect, it } from 'vitest';
import { LIMITS, TARGET_LANGS, checkApp, checkReplacement, checkSnippet, checkWord, defaultConfig, keyFromCode, languageName, parseConfig, parseStats } from './rulesLogic';

describe('dictation rules', () => {
  it('validates_rows', () => {
    expect(checkSnippet({ cue: 'x'.repeat(LIMITS.cue + 1), body: 'b' }, [])).toBe('tooLong');
    expect(checkSnippet({ cue: 'ma signature', body: 'x'.repeat(LIMITS.body + 1) }, [])).toBe('tooLong');
    expect(checkSnippet({ cue: 'Ma Signature ', body: 'Awa' }, [{ cue: 'ma signature', body: 'x' }])).toBe('duplicate');
    expect(checkSnippet({ cue: 'ma signature', body: 'Bonne journée,\nAwa' }, [])).toBeNull();
    expect(checkWord('x'.repeat(LIMITS.word + 1), [])).toBe('tooLong');
    expect(checkWord('kpodo', ['Kpodo'])).toBe('duplicate');
    expect(checkWord('  ', [])).toBe('empty');
    expect(checkWord('Ouidah', Array.from({ length: LIMITS.words }, (_, i) => `m${i}`))).toBe('tooMany');
    expect(checkReplacement({ from: 'ça va', to: 'ça va ?' }, [])).toBeNull();
    expect(checkReplacement({ from: 'ça va', to: '' }, [])).toBe('empty');
    expect(checkApp('com.apple.mail', [])).toBeNull();
    expect(checkApp('outlook.exe', [])).toBeNull();
    expect(checkApp('rm -rf /', [])).toBe('appId');
    expect(checkApp('COM.apple.mail', [{ app: 'com.apple.mail', style: 'verbatim' }])).toBe('duplicate');
  });

  it('parses_leniently_with_the_core_defaults', () => {
    expect(parseConfig(null, true)).toEqual(defaultConfig(true));
    expect(parseConfig(42, false).key).toBe('right_ctrl');
    const c = parseConfig({ key: 'right_option', polish: true, mode: 'translate', targetLang: 'pt-BR', rules: { words: ['Kpodo', 3], appStyles: [{ app: 'a.b', style: 'polished' }, { app: 'x', style: 'loud' }], defaultStyle: 'verbatim' } }, true);
    expect(c).toMatchObject({ key: 'right_option', polish: true, mode: 'translate', targetLang: 'pt-BR' });
    expect(c.rules).toMatchObject({ words: ['Kpodo'], appStyles: [{ app: 'a.b', style: 'polished' }], defaultStyle: 'verbatim', removeFillers: true });
    expect(parseConfig({ targetLang: 'klingon', mode: 'run' }, true)).toMatchObject({ targetLang: 'en', mode: 'polish' });
  });

  it('records_right_hand_modifiers_only', () => {
    expect(keyFromCode('MetaRight')).toBe('right_command');
    expect(keyFromCode('AltRight')).toBe('right_option');
    expect(keyFromCode('ControlRight')).toBe('right_ctrl');
    expect(keyFromCode('MetaLeft')).toBeNull();
    expect(keyFromCode('KeyA')).toBeNull();
  });

  it('offers_about_seventy_named_languages', () => {
    expect(TARGET_LANGS.length).toBeGreaterThanOrEqual(70);
    expect(new Set(TARGET_LANGS).size).toBe(TARGET_LANGS.length);
    expect(languageName('en')).toBe('Anglais');
    expect(languageName('yo')).not.toBe('yo');
  });

  it('stats_are_numbers', () => {
    expect(parseStats(null)).toBeNull();
    const s = parseStats({ words: 10, dictations: 1, wordsPerMinute: -3, minutesSaved: 'x', streak: 2, todayWords: 10, topApps: [['com.apple.mail', 10], [1, 2]] });
    expect(s).toEqual({ words: 10, dictations: 1, wordsPerMinute: 0, minutesSaved: 0, streak: 2, todayWords: 10, topApps: [['com.apple.mail', 10]] });
  });
});
