import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { emit } from '@tauri-apps/api/event';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { sourceRows } from '../daily/settingsLogic';
import { readPermissions } from '../screen/screenStore';
import { useSetting } from '../settings/useSetting';
import { Button } from '../ui/Button';
import { RowSwitch, SettingRow, SettingsGroup } from '../ui/Group';
import { PlainText } from '../ui/PlainText';
import { Segmented } from '../ui/Segmented';
import {
  CONFIG_KEY,
  KEYS,
  MODEL_KEY,
  MODES,
  SPOKEN,
  STYLES,
  TARGET_LANGS,
  checkApp,
  checkReplacement,
  checkSnippet,
  checkWord,
  keyFromCode,
  languageName,
  parseConfig,
  type DictKey,
  type DictationConfig,
  type Mode,
  type RuleError,
  type Rules,
  type Spoken,
  type Style,
} from './rulesLogic';
import { DictationStats } from './Stats';
import './dictation.css';

const t = fr.dictation;

const KEY_LABEL: Record<DictKey, string> = { right_command: t.keys.right_command, right_option: t.keys.right_option, right_ctrl: t.keys.right_ctrl, fn: t.keys.fn };
const STYLE_LABEL: Record<Style, string> = { verbatim: t.styles.verbatim, natural: t.styles.natural, polished: t.styles.polished };
const MODE_LABEL: Record<Mode, string> = { polish: t.modes.polish, prompt: t.modes.prompt, translate: t.modes.translate };
const MODE_HINT: Record<Mode, string> = { polish: t.modeHints.polish, prompt: t.modeHints.prompt, translate: t.modeHints.translate };
const SPOKEN_LABEL: Record<Spoken, string> = { fr: t.langs.fr, en: t.langs.en, auto: t.langs.auto };
const ERROR: Record<RuleError, string> = { empty: t.errors.empty, tooLong: t.errors.tooLong, duplicate: t.errors.duplicate, tooMany: t.errors.tooMany, appId: t.errors.appId };
const WHERE = { online: t.where.online, local: t.where.local, refuse: t.where.refuse };

const languages = [...TARGET_LANGS].map((code) => ({ code, name: languageName(code) })).sort((a, b) => a.name.localeCompare(b.name, 'fr'));
const identity = (v: unknown) => v;
const goTo = (section: string) => void emit('settings-goto', { section });

/** The key: chosen in the list, or recorded by pressing it (Fn sends no key event: list only). */
function KeyPicker({ value, onChange }: { value: DictKey; onChange: (k: DictKey) => void }) {
  const [recording, setRecording] = useState(false);
  const onKeyDown = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (!recording) return;
    e.preventDefault();
    const key = keyFromCode(e.code);
    if (key) {
      setRecording(false);
      onChange(key);
    } else if (e.key === 'Escape') setRecording(false);
  };
  return (
    <span className="row-controls">
      <select aria-labelledby="dictation.key-label" value={value} onChange={(e) => onChange(e.target.value as DictKey)}>
        {KEYS.map((k) => (
          <option key={k} value={k}>
            {KEY_LABEL[k]}
          </option>
        ))}
      </select>
      <Button variant="secondary" aria-pressed={recording} title={t.recordHint} onClick={() => setRecording((r) => !r)} onKeyDown={onKeyDown} onBlur={() => setRecording(false)}>
        {recording ? t.recording : t.record}
      </Button>
    </span>
  );
}

/** A one-field « Ajouter » line; the error replaces the hint. */
function AddLine({ label, check, onAdd, max }: { label: string; check: (v: string) => RuleError | null; onAdd: (v: string) => void; max: number }) {
  const [value, setValue] = useState('');
  const [error, setError] = useState<RuleError | null>(null);
  const add = () => {
    const e = check(value);
    setError(e);
    if (!e) {
      onAdd(value.trim());
      setValue('');
    }
  };
  return (
    <div className="dict-add">
      <input type="text" aria-label={label} placeholder={label} value={value} maxLength={max} aria-invalid={error ? true : undefined} onChange={(e) => setValue(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && add()} />
      <Button variant="secondary" onClick={add}>
        {t.add}
      </Button>
      {error && <span className="ui-error">{ERROR[error]}</span>}
    </div>
  );
}

/** Two fields (dit → écrit, déclencheur → texte); `multiline` for a snippet's body. */
function AddPair({ labels, check, onAdd, multiline = false }: { labels: [string, string]; check: (a: string, b: string) => RuleError | null; onAdd: (a: string, b: string) => void; multiline?: boolean }) {
  const [a, setA] = useState('');
  const [b, setB] = useState('');
  const [error, setError] = useState<RuleError | null>(null);
  const add = () => {
    const e = check(a, b);
    setError(e);
    if (!e) {
      onAdd(a.trim(), multiline ? b : b.trim());
      setA('');
      setB('');
    }
  };
  return (
    <div className="dict-add" data-multiline={multiline || undefined}>
      <input type="text" aria-label={labels[0]} placeholder={labels[0]} value={a} onChange={(e) => setA(e.target.value)} aria-invalid={error ? true : undefined} />
      {multiline ? (
        <textarea aria-label={labels[1]} placeholder={labels[1]} rows={3} value={b} onChange={(e) => setB(e.target.value)} />
      ) : (
        <input type="text" aria-label={labels[1]} placeholder={labels[1]} value={b} onChange={(e) => setB(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && add()} />
      )}
      <Button variant="secondary" onClick={add}>
        {t.add}
      </Button>
      {error && <span className="ui-error">{ERROR[error]}</span>}
    </div>
  );
}

/**
 * Réglages › « Dictée »: the key, the style per app, the owner's words, replacements and snippets,
 * the AI clean-up (local unless « Confidentialité » allows it online) and the numbers. Nothing is
 * read from the microphone here, nothing is downloaded (models are in « Transcription »).
 */
export function DictationSettings() {
  const { value: cfg, save } = useSetting<DictationConfig>(CONFIG_KEY, (v) => parseConfig(v));
  const { value: model } = useSetting<unknown>(MODEL_KEY, identity);
  const { value: policies } = useSetting<unknown>('privacy.sources', identity);
  const { value: legacy } = useSetting<unknown>('privacy.local_only_sources', identity);
  // Several quick edits build on the latest wanted value, not the last one shown.
  const latest = useRef<DictationConfig | undefined>(undefined);
  useEffect(() => {
    latest.current = cfg;
  }, [cfg]);
  // The key is heard only with Accessibility: read on open and on focus (a status read, never a prompt).
  const [axDenied, setAxDenied] = useState(false);
  useEffect(() => {
    let active = true;
    const read = () =>
      void readPermissions(invoke)
        .then((s) => active && setAxDenied(s?.accessibility === 'denied'))
        .catch(() => undefined);
    read();
    window.addEventListener('focus', read);
    return () => {
      active = false;
      window.removeEventListener('focus', read);
    };
  }, []);
  if (!cfg) return null;

  const update = (change: (c: DictationConfig) => DictationConfig) => {
    const next = change(latest.current ?? cfg);
    latest.current = next;
    void save(next);
  };
  const rules = (change: (r: Rules) => Rules) => update((c) => ({ ...c, rules: change(c.rules) }));
  const policy = policies === undefined ? undefined : (sourceRows(policies, legacy).find((r) => r.source === 'dictation')?.policy ?? 'local');
  const { words, replacements, snippets, appStyles } = cfg.rules;

  return (
    <>
      <SettingsGroup title={t.keyGroup}>
        <SettingRow id="dictation.enabled" label={t.enabled} hint={t.enabledHint} control={<RowSwitch rowId="dictation.enabled" checked={cfg.enabled} onChange={(on) => update((c) => ({ ...c, enabled: on }))} />} />
        {cfg.enabled && axDenied && (
          <SettingRow
            id="dictation.accessibility"
            label={t.axMissing}
            hint={t.axMissingHint}
            control={
              // Opens the System Settings pane only: no macOS prompt.
              <Button variant="secondary" onClick={() => void invoke('screen_open_settings', { p: 'accessibility' }).catch(() => undefined)}>
                {t.axOpen}
              </Button>
            }
          />
        )}
        <SettingRow id="dictation.key" label={t.key} hint={t.keyHint} control={<KeyPicker value={cfg.key} onChange={(key) => update((c) => ({ ...c, key }))} />} />
        <SettingRow id="dictation.hands_free" label={t.handsFree} hint={t.handsFreeHint} control={<span className="row-value">{t.handsFreeValue}</span>} />
        <SettingRow
          id="dictation.lang"
          label={t.lang}
          control={
            <select aria-labelledby="dictation.lang-label" value={cfg.lang} onChange={(e) => update((c) => ({ ...c, lang: e.target.value as Spoken }))}>
              {SPOKEN.map((l) => (
                <option key={l} value={l}>
                  {SPOKEN_LABEL[l]}
                </option>
              ))}
            </select>
          }
        />
      </SettingsGroup>

      <SettingsGroup title={t.modelGroup}>
        <SettingRow
          id="dictation.model"
          label={t.model}
          hint={t.modelHint}
          control={
            <span className="row-controls">
              {typeof model === 'string' && (
                <span className="row-value">
                  <PlainText value={model} max={60} />
                </span>
              )}
              <Button variant="secondary" onClick={() => goTo('transcription')}>
                {t.modelOpen}
              </Button>
            </span>
          }
        />
      </SettingsGroup>

      <SettingsGroup title={t.writingGroup} footer={t.stylesHint}>
        <SettingRow
          id="dictation.default_style"
          label={t.defaultStyle}
          control={<Segmented label={t.defaultStyle} options={STYLES.map((s) => ({ value: s, label: STYLE_LABEL[s] }))} value={cfg.rules.defaultStyle} onChange={(s) => rules((r) => ({ ...r, defaultStyle: s }))} />}
        />
        <SettingRow id="dictation.fillers" label={t.fillers} hint={t.fillersHint} control={<RowSwitch rowId="dictation.fillers" checked={cfg.rules.removeFillers} onChange={(on) => rules((r) => ({ ...r, removeFillers: on }))} />} />
        <SettingRow id="dictation.app_styles" label={t.appStyles} hint={t.appStylesHint} control={null}>
          <ul className="list dict-list">
            {appStyles.map((a) => (
              <li key={a.app} className="list-row">
                <span className="dict-mono">
                  <PlainText value={a.app} max={60} />
                </span>
                <span className="row-controls">
                  <Segmented
                    label={fmt(t.styleOf, { app: a.app })}
                    options={STYLES.map((s) => ({ value: s, label: STYLE_LABEL[s] }))}
                    value={a.style}
                    onChange={(style) => rules((r) => ({ ...r, appStyles: r.appStyles.map((x) => (x.app === a.app ? { ...x, style } : x)) }))}
                  />
                  <Button variant="plain" onClick={() => rules((r) => ({ ...r, appStyles: r.appStyles.filter((x) => x.app !== a.app) }))}>
                    {t.remove}
                  </Button>
                </span>
              </li>
            ))}
          </ul>
          <AddLine label={t.appId} max={128} check={(v) => checkApp(v, appStyles)} onAdd={(app) => rules((r) => ({ ...r, appStyles: [...r.appStyles, { app, style: 'verbatim' }] }))} />
        </SettingRow>
      </SettingsGroup>

      <SettingsGroup title={t.aiGroup} footer={t.late}>
        <SettingRow id="dictation.polish" label={t.polish} hint={t.polishHint} control={<RowSwitch rowId="dictation.polish" checked={cfg.polish} onChange={(on) => update((c) => ({ ...c, polish: on }))} />} />
        <SettingRow
          id="dictation.where"
          label={policy ? WHERE[policy] : ''}
          control={
            <Button variant="secondary" onClick={() => goTo('privacy')}>
              {t.privacyOpen}
            </Button>
          }
        />
        <SettingRow
          id="dictation.mode"
          label={t.mode}
          hint={MODE_HINT[cfg.mode]}
          control={<Segmented label={t.mode} options={MODES.map((m) => ({ value: m, label: MODE_LABEL[m] }))} value={cfg.mode} onChange={(mode) => update((c) => ({ ...c, mode }))} />}
        />
        {cfg.mode === 'translate' && (
          <SettingRow
            id="dictation.target_lang"
            label={t.targetLang}
            control={
              <select aria-labelledby="dictation.target_lang-label" value={cfg.targetLang} onChange={(e) => update((c) => ({ ...c, targetLang: e.target.value }))}>
                {languages.map((l) => (
                  <option key={l.code} value={l.code}>
                    {l.name}
                  </option>
                ))}
              </select>
            }
          />
        )}
      </SettingsGroup>

      <SettingsGroup id="dictation.dictionary" title={t.dictionaryGroup} footer={t.dictionaryHint}>
        <ul className="dict-chips" aria-label={t.dictionaryGroup}>
          {words.map((w) => (
            <li key={w}>
              <PlainText value={w} max={40} />
              <button type="button" className="dict-chip-x" aria-label={`${t.remove} ${w}`} onClick={() => rules((r) => ({ ...r, words: r.words.filter((x) => x !== w) }))}>
                ×
              </button>
            </li>
          ))}
        </ul>
        <AddLine label={t.word} max={40} check={(v) => checkWord(v, words)} onAdd={(w) => rules((r) => ({ ...r, words: [...r.words, w] }))} />
      </SettingsGroup>

      <SettingsGroup id="dictation.replacements" title={t.replacementsGroup} footer={t.replacementsHint}>
        <ul className="list dict-list">
          {replacements.map((x) => (
            <li key={x.from} className="list-row">
              <span aria-label={fmt(t.replacement, { from: x.from, to: x.to })}>
                <PlainText value={x.from} max={60} /> <span className="dict-arrow" aria-hidden="true">→</span> <PlainText value={x.to} max={80} />
              </span>
              <Button variant="plain" onClick={() => rules((r) => ({ ...r, replacements: r.replacements.filter((y) => y.from !== x.from) }))}>
                {t.remove}
              </Button>
            </li>
          ))}
        </ul>
        <AddPair labels={[t.from, t.to]} check={(from, to) => checkReplacement({ from, to }, replacements)} onAdd={(from, to) => rules((r) => ({ ...r, replacements: [...r.replacements, { from, to }] }))} />
      </SettingsGroup>

      <SettingsGroup id="dictation.snippets" title={t.snippetsGroup} footer={t.snippetsHint}>
        <ul className="list dict-list">
          {snippets.map((x) => (
            <li key={x.cue} className="list-row">
              <span className="list-main">
                <PlainText value={x.cue} max={60} />
                <span className="muted dict-body">
                  <PlainText value={x.body} max={160} />
                </span>
              </span>
              <Button variant="plain" onClick={() => rules((r) => ({ ...r, snippets: r.snippets.filter((y) => y.cue !== x.cue) }))}>
                {t.remove}
              </Button>
            </li>
          ))}
        </ul>
        <AddPair multiline labels={[t.cue, t.body]} check={(cue, body) => checkSnippet({ cue, body }, snippets)} onAdd={(cue, body) => rules((r) => ({ ...r, snippets: [...r.snippets, { cue, body }] }))} />
      </SettingsGroup>

      <DictationStats />
    </>
  );
}
