import { useEffect, useReducer, useState } from 'react';
import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import type { Automation, BuiltinAction, HotkeyBinding, TapBinding, TapPattern, TriggerAction } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { automationRow } from '../daily/dailyStore';
import { HotkeyList } from './HotkeyList';
import { TapCalibration } from './TapCalibration';
import {
  BUILTIN_ACTIONS,
  CALENDAR_MAX,
  CALENDAR_MIN,
  KEYS,
  actionLabel,
  calendarCondition,
  defaultTapBindings,
  eventRequest,
  folderMessage,
  initialTriggers,
  loadTriggers,
  newRuleId,
  parseHeard,
  pickFolder,
  reduceTriggers,
  sideChoices,
  tapRow,
  validateBinding,
  type HotkeyStatus,
  type Invoke,
} from './triggersStore';

const invoke = tauriInvoke as Invoke;
const T = fr.triggers;

/** A built-in action, or the owner's own words for Ifa. */
export function ActionPicker({ value, onChange }: { value: TriggerAction; onChange: (a: TriggerAction) => void }) {
  return (
    <div className="inline-form">
      <label className="field">
        {T.actions.title}
        <select
          value={value.kind === 'builtin' ? value.id : 'instruction'}
          onChange={(e) => onChange(e.target.value === 'instruction' ? { kind: 'instruction', text: '' } : { kind: 'builtin', id: e.target.value as BuiltinAction })}
        >
          {BUILTIN_ACTIONS.map((a) => (
            <option key={a} value={a}>
              {T.actions.builtin[a]}
            </option>
          ))}
          <option value="instruction">{T.actions.instruction}</option>
        </select>
      </label>
      {value.kind === 'instruction' && (
        <label className="field grow">
          {T.actions.instructionLabel}
          <input
            type="text"
            maxLength={500}
            value={value.text}
            placeholder={T.actions.instructionPlaceholder}
            onChange={(e) => onChange({ kind: 'instruction', text: e.target.value })}
          />
        </label>
      )}
    </div>
  );
}

/** Onglet « Déclencheurs » : tapotements, raccourcis, événements. */
export function TriggerSettings() {
  const [s, dispatch] = useReducer(reduceTriggers, initialTriggers);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    void loadTriggers(invoke).then((evs) => evs.forEach(dispatch));
    const w = getCurrentWebviewWindow();
    const offHeard = w.listen<unknown>('tap-detected', (e) => {
      const heard = parseHeard(e.payload);
      if (heard) dispatch({ kind: 'tap_detected', heard });
    });
    const offSide = w.listen<{ ok?: unknown }>('tap-side-calibrated', (e) => dispatch({ kind: 'side_calibrated', ok: e.payload?.ok === true }));
    return () => {
      void offHeard.then((f) => f());
      void offSide.then((f) => f());
      // Leaving the tab ends a test in progress.
      void invoke('taps_calibrate', { on: false }).catch(() => undefined);
    };
  }, []);

  const save = async (key: string, value: unknown): Promise<boolean> => {
    try {
      await invoke('settings_set', { key, value });
      setFailed(false);
      return true;
    } catch {
      setFailed(true);
      return false;
    }
  };
  const saveTaps = (bindings: TapBinding[]) => void save(KEYS.taps, bindings).then((ok) => ok && dispatch({ kind: 'taps', bindings }));
  const saveHotkeys = (bindings: HotkeyBinding[]) =>
    void save(KEYS.hotkeys, bindings).then((ok) => {
      if (!ok) return;
      dispatch({ kind: 'hotkeys', bindings });
      // The core registers them after the save: read their status once it had the time to.
      setTimeout(() => void invoke<HotkeyStatus[]>('hotkeys_status').then((statuses) => dispatch({ kind: 'statuses', statuses })).catch(() => undefined), 500);
    });

  if (!s.loaded) return <p className="muted">{fr.prefs.loading}</p>;
  return (
    <>
      <TapsSection s={s} dispatch={dispatch} save={save} saveTaps={saveTaps} />
      <HotkeyList bindings={s.hotkeys} statuses={s.statuses} save={saveHotkeys} />
      <EventsSection events={s.events} folder={s.folder} dispatch={dispatch} />
      {failed && <p className="note note-error">{T.saveFailed}</p>}
    </>
  );
}

function TapsSection({
  s,
  dispatch,
  save,
  saveTaps,
}: {
  s: typeof initialTriggers;
  dispatch: Parameters<typeof TapCalibration>[0]['dispatch'];
  save: (key: string, value: unknown) => Promise<boolean>;
  saveTaps: (b: TapBinding[]) => void;
}) {
  const t = T.taps;
  const [count, setCount] = useState<2 | 3 | 4>(2);
  const [side, setSide] = useState<TapPattern['side']>('any');
  const [action, setAction] = useState<TriggerAction>({ kind: 'builtin', id: 'listen' });
  const [problem, setProblem] = useState<string | null>(null);
  const rows = s.taps.map((b) => ({ b, ...tapRow(b, s.sideAvailable) }));
  const add = () => {
    const b: TapBinding = { id: newRuleId('tap', s.taps), pattern: { count, side: s.sideAvailable ? side : 'any' }, action };
    const check = validateBinding('tap', b, s.taps);
    if (check !== 'ok') return setProblem(check === 'full' ? t.full : check === 'duplicate' ? t.duplicate : t.invalid);
    setProblem(null);
    saveTaps([...s.taps, b]);
  };
  return (
    <section className="group">
      <h3>{t.title}</h3>
      <label className="check">
        <input
          type="checkbox"
          checked={s.enabled}
          onChange={(e) => {
            const on = e.target.checked;
            void save(KEYS.tapsEnabled, on).then((ok) => ok && dispatch({ kind: 'enabled', on }));
          }}
        />
        <span>{t.enable}</span>
      </label>
      <p className="hint">{t.needsMic}</p>
      <label className="field">
        {t.sensitivity}
        <span className="inline-form">
          <span className="hint">{t.low}</span>
          <input
            type="range"
            min={0}
            max={1}
            step={0.05}
            value={s.sensitivity}
            aria-label={t.sensitivity}
            onChange={(e) => dispatch({ kind: 'sensitivity', value: Number(e.target.value) })}
            onPointerUp={(e) => void save(KEYS.sensitivity, Number((e.target as HTMLInputElement).value))}
            onKeyUp={(e) => void save(KEYS.sensitivity, Number((e.target as HTMLInputElement).value))}
          />
          <span className="hint">{t.high}</span>
        </span>
      </label>
      {!s.sideAvailable && <p className="hint">{t.noSide}</p>}
      <ul className="list" aria-label={t.bindings}>
        {rows.map(({ b, label, inactive }) => (
          <li key={b.id} className="list-row">
            <span className="list-main">
              <span>
                {label} → {actionLabel(b.action)}
              </span>
              {inactive && <span className="tag tag-warn">{t.inactive}</span>}
            </span>
            <button type="button" className="btn btn-danger" onClick={() => saveTaps(s.taps.filter((x) => x.id !== b.id))}>
              {fr.prefs.remove}
            </button>
          </li>
        ))}
      </ul>
      {rows.some((r) => r.inactive) && (
        <button type="button" className="btn" onClick={() => saveTaps(defaultTapBindings(false))}>
          {t.useSideless}
        </button>
      )}
      <div className="inline-form">
        <label className="field">
          {t.count}
          <select value={count} onChange={(e) => setCount(Number(e.target.value) as 2 | 3 | 4)}>
            {[2, 3, 4].map((n) => (
              <option key={n} value={n}>
                {n}
              </option>
            ))}
          </select>
        </label>
        {s.sideAvailable && (
          <label className="field">
            {t.sideLabel}
            <select value={side} onChange={(e) => setSide(e.target.value as TapPattern['side'])}>
              {sideChoices(s.sideAvailable).map((c) => (
                <option key={c} value={c}>
                  {t.side[c]}
                </option>
              ))}
            </select>
          </label>
        )}
      </div>
      <ActionPicker value={action} onChange={setAction} />
      <div className="actions actions-start">
        <button type="button" className="btn" onClick={add}>
          {t.add}
        </button>
        <button type="button" className="btn" onClick={() => saveTaps(defaultTapBindings(s.sideAvailable))}>
          {t.reset}
        </button>
        {problem && <span className="note-error">{problem}</span>}
      </div>
      <TapCalibration s={s} dispatch={dispatch} />
    </section>
  );
}

function EventsSection({
  events,
  folder,
  dispatch,
}: {
  events: Automation[];
  folder: typeof initialTriggers.folder;
  dispatch: Parameters<typeof TapCalibration>[0]['dispatch'];
}) {
  const E = T.events;
  const [calendar, setCalendar] = useState<ReturnType<typeof calendarCondition> | null>(null);
  const [pattern, setPattern] = useState('');
  const [fileWords, setFileWords] = useState('');
  const [minutes, setMinutes] = useState('10');
  const [title, setTitle] = useState('');
  const [calWords, setCalWords] = useState('');
  const [sent, setSent] = useState<'ok' | 'failed' | null>(null);
  useEffect(() => {
    void Promise.all([
      invoke<unknown>('settings_get', { key: 'calendar.sources' }).catch(() => null),
      invoke<unknown>('settings_get', { key: 'privacy.sources' }).catch(() => null),
    ]).then(([sources, privacy]) => setCalendar(calendarCondition(sources, privacy)));
  }, []);
  const reload = () => void invoke<{ items: Automation[] }>('automations_list').then((r) => dispatch({ kind: 'automations', items: r.items })).catch(() => undefined);
  const act = (id: string, action: 'pause' | 'resume' | 'delete') => void invoke('automation_act', { id, action }).then(reload).catch(() => undefined);
  const ask = (text: string | null) => {
    if (!text) return setSent('failed');
    void invoke('agent_ask', { text })
      .then(() => setSent('ok'))
      .catch(() => setSent('failed'));
  };
  const picked = folder?.ok && folder.path ? folder.path : null;
  const msg = folder ? folderMessage(folder) : null;
  return (
    <section className="group">
      <h3>{E.title}</h3>
      <p className="hint">{E.hint}</p>
      <ul className="list">
        {events.length === 0 && <li className="list-row muted">{E.empty}</li>}
        {events.map((a) => (
          <li key={a.id} className="list-row">
            <span className="list-main">
              <span>{a.title}</span>
              <span className="hint">
                {automationRow(a).when}
                {a.state === 'paused' && ` — ${E.paused}`}
              </span>
            </span>
            <span className="inline-form">
              <button type="button" className="btn" onClick={() => act(a.id, a.state === 'active' ? 'pause' : 'resume')}>
                {a.state === 'active' ? E.pause : E.resume}
              </button>
              <button type="button" className="btn btn-danger" onClick={() => act(a.id, 'delete')}>
                {E.delete}
              </button>
            </span>
          </li>
        ))}
      </ul>

      <h4>{E.folder.title}</h4>
      <p className="hint">{E.folder.pickHint}</p>
      <button type="button" className="btn" onClick={() => void pickFolder(invoke).then(dispatch)}>
        {E.folder.pick}
      </button>
      {msg && msg.text && <p className={msg.error ? 'note note-warn' : 'hint'}>{msg.text}</p>}
      {picked && (
        <>
          <label className="field">
            {E.folder.pattern}
            <input type="text" maxLength={64} value={pattern} placeholder={E.folder.patternPlaceholder} onChange={(e) => setPattern(e.target.value)} />
          </label>
          <label className="field">
            {E.instruction}
            <input type="text" maxLength={400} value={fileWords} onChange={(e) => setFileWords(e.target.value)} />
          </label>
          <div className="actions actions-start">
            <button
              type="button"
              className="btn btn-primary"
              disabled={!fileWords.trim()}
              onClick={() => ask(eventRequest({ kind: 'file', path: picked, pattern, instruction: fileWords }))}
            >
              {E.create}
            </button>
          </div>
        </>
      )}

      <h4>{E.calendar.title}</h4>
      {calendar && !calendar.ok && <p className="note note-warn">{E.calendar[calendar.reason]}</p>}
      <fieldset disabled={!calendar?.ok} className="plain">
        <label className="field">
          {E.calendar.minutes}
          <input type="number" min={CALENDAR_MIN} max={CALENDAR_MAX} value={minutes} onChange={(e) => setMinutes(e.target.value)} />
        </label>
        <label className="field">
          {E.calendar.titleFilter}
          <input type="text" maxLength={80} value={title} onChange={(e) => setTitle(e.target.value)} />
        </label>
        <label className="field">
          {E.instruction}
          <input type="text" maxLength={400} value={calWords} onChange={(e) => setCalWords(e.target.value)} />
        </label>
        <div className="actions actions-start">
          <button
            type="button"
            className="btn btn-primary"
            disabled={!calWords.trim()}
            onClick={() => ask(eventRequest({ kind: 'calendar', minutes: Number(minutes), title, instruction: calWords }))}
          >
            {E.create}
          </button>
        </div>
      </fieldset>
      {sent === 'ok' && <p className="note">{E.created}</p>}
      {sent === 'failed' && <p className="note note-error">{E.failed}</p>}
    </section>
  );
}
