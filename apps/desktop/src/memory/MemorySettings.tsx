import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { LocalLibraryEntry, MemoryStats } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt, formatBytes } from '../i18n/format';
import { dateInputValue, parseIntIn, storageGrowth } from './memoryLogic';
import { PressureBanner } from './MemoryView';

const t = fr.memory.settings;

/** A brain setting read once, written on change (`undefined` until read). */
function useSetting<T>(key: string, fallback: T, valid: (v: unknown) => v is T) {
  const [value, setValue] = useState<T | undefined>(undefined);
  useEffect(() => {
    invoke<unknown>('settings_get', { key })
      .then((v) => setValue(valid(v) ? v : fallback))
      .catch(() => setValue(fallback));
  }, [key]); // `fallback` and `valid` are constants of each call site
  const save = (next: T) => void invoke('settings_set', { key, value: next }).then(() => setValue(next)).catch(() => undefined);
  return [value, save, setValue] as const;
}

const isBool = (v: unknown): v is boolean => typeof v === 'boolean';
const isStr = (v: unknown): v is string => typeof v === 'string';
const isInt = (v: unknown): v is number => Number.isInteger(v);
const isIntOrNull = (v: unknown): v is number | null => v === null || Number.isInteger(v);

function Check({ label, hint, checked, onChange }: { label: string; hint?: string; checked: boolean | undefined; onChange: (v: boolean) => void }) {
  if (checked === undefined) return null;
  return (
    <>
      <label className="check">
        <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} />
        <span>{label}</span>
      </label>
      {hint && <p className="hint">{hint}</p>}
    </>
  );
}

/** Whole-number field saved on blur when within bounds. */
function IntField({ label, value, min, max, onSave }: { label: string; value: number; min: number; max: number; onSave: (n: number) => void }) {
  const [text, setText] = useState(String(value));
  const [bad, setBad] = useState(false);
  useEffect(() => setText(String(value)), [value]);
  return (
    <label className="field">
      {label}
      <input
        className="short"
        inputMode="numeric"
        value={text}
        aria-invalid={bad}
        onChange={(e) => setText(e.target.value)}
        onBlur={() => {
          const n = parseIntIn(text, min, max);
          setBad(n === null);
          if (n !== null && n !== value) onSave(n);
        }}
      />
      {bad && <span className="note-error">{t.invalid}</span>}
    </label>
  );
}

function Storage({ stats }: { stats: MemoryStats | null }) {
  const [keepDays, saveKeep] = useSetting<number | null>('memory.decay.compact_after_days', null, isIntOrNull);
  if (!stats || keepDays === undefined) return null;
  const today = dateInputValue(Date.now());
  const growth = (d: number) => {
    const g = storageGrowth(stats.storageHistory, d, today);
    return g === null ? t.growthUnknown : formatBytes(Math.max(0, g));
  };
  return (
    <section className="group" id="memory.storage">
      <label className="check">
        <input type="checkbox" checked={keepDays === null} onChange={(e) => saveKeep(e.target.checked ? null : 365)} />
        <span>{t.keepFull}</span>
      </label>
      {keepDays !== null && <IntField label={t.compactAfter} value={keepDays} min={30} max={3650} onSave={saveKeep} />}
      <p className="hint">{fmt(t.size, { size: formatBytes(stats.dbBytes) })}</p>
      <p className="hint">{fmt(t.growth, { d30: growth(30), d90: growth(90) })}</p>
    </section>
  );
}

interface FilterView {
  filter: { neverBundleIds: string[]; neverTitlePatterns: string[] } | null;
  floor: { neverBundleIds: string[]; neverTitlePatterns: string[] };
}

const lines = (s: string) =>
  s
    .split('\n')
    .map((l) => l.trim())
    .filter(Boolean);

function ActivitySettings() {
  const [enabled, , setEnabled] = useSetting('activity.enabled', true, isBool);
  const [retention, saveRetention] = useSetting('activity.retention_days', 90, isInt);
  const [view, setView] = useState<FilterView | null>(null);
  const [apps, setApps] = useState('');
  const [titles, setTitles] = useState('');
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    invoke<FilterView>('activity_filter_get')
      .then((v) => {
        setView(v);
        setApps((v.filter?.neverBundleIds ?? []).join('\n'));
        setTitles((v.filter?.neverTitlePatterns ?? []).join('\n'));
      })
      .catch(() => undefined);
  }, []);
  const save = async () => {
    try {
      const saved = await invoke<FilterView['floor']>('activity_filter_set', { filter: { neverBundleIds: lines(apps), neverTitlePatterns: lines(titles) } });
      setApps(saved.neverBundleIds.join('\n'));
      setTitles(saved.neverTitlePatterns.join('\n'));
      setView((v) => v && { ...v, filter: saved });
      setFailed(false);
    } catch {
      setFailed(true);
    }
  };
  return (
    <section className="group" id="memory.activity">
      <h3>{t.activity}</h3>
      <Check
        label={t.activity}
        hint={t.activityHint}
        checked={enabled}
        onChange={(next) => void invoke('activity_set_enabled', { enabled: next }).then(() => setEnabled(next)).catch(() => undefined)}
      />
      {retention !== undefined && <IntField label={t.retention} value={retention} min={7} max={3650} onSave={saveRetention} />}
      <h3 id="memory.never">{t.neverTitle}</h3>
      {view?.filter === null && <p className="note note-warn">{t.filterUnavailable}</p>}
      {view && (
        <p className="hint">
          {t.floor}{' '}
          {view.floor.neverBundleIds.map((id) => (
            <span key={id} className="tag" title={id}>
              {id}
            </span>
          ))}
        </p>
      )}
      <p className="hint">{t.neverHint}</p>
      <textarea rows={4} value={apps} spellCheck={false} aria-label={t.neverTitle} onChange={(e) => setApps(e.target.value)} />
      <label className="field">
        {t.neverTitles}
        <textarea rows={3} value={titles} spellCheck={false} onChange={(e) => setTitles(e.target.value)} />
      </label>
      <div className="actions actions-start">
        <button type="button" className="btn btn-primary" onClick={() => void save()}>
          {fr.prefs.save}
        </button>
        {failed && <span className="note-error">{fr.prefs.saveFailed}</span>}
      </div>
    </section>
  );
}

function Embedding({ stats }: { stats: MemoryStats | null }) {
  const [entry, setEntry] = useState<LocalLibraryEntry | null>(null);
  const [started, setStarted] = useState(false);
  useEffect(() => {
    if (!stats || stats.embeddingState !== 'absent') return;
    invoke<{ models: LocalLibraryEntry[] }>('models_local_library')
      .then((lib) => {
        const emb = lib.models.filter((m) => m.group === 'embedding' && !m.installed);
        setEntry(emb.find((m) => m.id === stats.embeddingModel) ?? emb.find((m) => m.recommended) ?? null);
      })
      .catch(() => undefined);
  }, [stats]);
  if (!stats) return null;
  return (
    <section className="group" id="memory.embedding">
      <h3>{t.embedding}</h3>
      <p className="hint">
        {stats.embeddingModel ?? '—'} · {t.embeddingStates[stats.embeddingState]} · {t.embeddingModes[stats.mode]}
      </p>
      {entry && (
        <button
          type="button"
          className="btn"
          disabled={started}
          onClick={() => {
            setStarted(true);
            void invoke('models_local_download', { params: { id: entry.id } }).catch(() => setStarted(false));
          }}
        >
          {started ? t.downloading : `${t.download} (${entry.label})`}
        </button>
      )}
    </section>
  );
}

/** « Mémoire » tab of the settings. */
export function MemorySettings() {
  const [enabled, saveEnabled] = useSetting('memory.enabled', true, isBool);
  const [mode, saveMode] = useSetting<'auto' | 'local'>('memory.extraction_mode', 'auto', (v): v is 'auto' | 'local' => v === 'auto' || v === 'local');
  const [dailyAt, saveDailyAt] = useSetting('memory.summary.daily_at', '21:30', isStr);
  const [weeklyDay, saveWeeklyDay] = useSetting('memory.summary.weekly_day', 0, isInt);
  const [recall, saveRecall] = useSetting('memory.auto_recall', true, isBool);
  const [recallItems, saveRecallItems] = useSetting('memory.auto_recall.max_items', 5, isInt);
  const [lock, , setLock] = useSetting('memory.view_requires_unlock', true, isBool);
  const [minFree, saveMinFree] = useSetting('memory.pressure.min_free_gb', 5, isInt);
  const [condense, saveCondense] = useSetting('memory.pressure.condense', true, isBool);
  const [stats, setStats] = useState<MemoryStats | null>(null);
  useEffect(() => {
    invoke<MemoryStats>('memory_stats')
      .then(setStats)
      .catch(() => undefined);
  }, []);

  return (
    <div className="prefs-page">
      <PressureBanner />
      <section className="group" id="memory.enabled">
        <Check label={t.enabled} checked={enabled} onChange={saveEnabled} />
        {stats && (
          <p className="hint">
            {fmt(t.counts, { episodes: stats.episodes, facts: stats.facts, entities: stats.entities, summaries: stats.summaries })}
            {stats.pendingExtraction + stats.waitingLocal > 0 && ` · ${fmt(t.pending, { n: stats.pendingExtraction + stats.waitingLocal })}`}
          </p>
        )}
        <div className="actions actions-start">
          <button type="button" className="btn btn-primary" onClick={() => void invoke('memory_open').catch(() => undefined)}>
            {t.open}
          </button>
        </div>
      </section>
      <section className="group" id="memory.extraction">
        <h3>{t.extraction}</h3>
        <div className="segmented" role="group" aria-label={t.extraction}>
          {(['auto', 'local'] as const).map((m) => (
            <button key={m} type="button" aria-pressed={mode === m} onClick={() => saveMode(m)}>
              {t.extractionModes[m]}
            </button>
          ))}
        </div>
      </section>
      <section className="group inline-form" id="memory.summaries">
        <label className="field">
          {t.dailyAt}
          {dailyAt !== undefined && <input type="time" value={dailyAt} onChange={(e) => /^([01]\d|2[0-3]):[0-5]\d$/.test(e.target.value) && saveDailyAt(e.target.value)} />}
        </label>
        <label className="field">
          {t.weeklyDay}
          {weeklyDay !== undefined && (
            <select value={weeklyDay} onChange={(e) => saveWeeklyDay(Number(e.target.value))}>
              {t.weekdays.map((d, i) => (
                <option key={d} value={i}>
                  {d}
                </option>
              ))}
            </select>
          )}
        </label>
      </section>
      <Storage stats={stats} />
      <section className="group" id="memory.recall">
        <Check label={t.autoRecall} hint={t.autoRecallHint} checked={recall} onChange={saveRecall} />
        {recall && recallItems !== undefined && <IntField label={t.autoRecallItems} value={recallItems} min={3} max={5} onSave={saveRecallItems} />}
      </section>
      <section className="group" id="memory.lock">
        <Check
          label={t.lock}
          hint={t.lockHint}
          checked={lock}
          // Turning it off asks Touch ID (core side); the box follows only what was saved.
          onChange={(next) => void invoke('memory_lock_set', { required: next }).then(() => setLock(next)).catch(() => undefined)}
        />
      </section>
      <ActivitySettings />
      <section className="group" id="memory.disk">
        <h3>{t.pressureTitle}</h3>
        {minFree !== undefined && <IntField label={t.minFree} value={minFree} min={1} max={1000} onSave={saveMinFree} />}
        <Check label={t.condense} checked={condense} onChange={saveCondense} />
      </section>
      <Embedding stats={stats} />
    </div>
  );
}
