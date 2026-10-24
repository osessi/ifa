import { useEffect, useReducer, useRef, useState, type ReactNode } from 'react';
import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import type { Automation, BuiltinAction, HotkeyBinding, TapBinding, TapPattern, TriggerAction } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { notifySave } from '../ui/SaveToast';
import { automationRow } from '../daily/dailyStore';
import { displayText } from '../graph/text';
import { Button } from '../ui/Button';
import { ConfirmDialog } from '../ui/ConfirmDialog';
import { RowSwitch, SettingRow, SettingsGroup } from '../ui/Group';
import { PlainText } from '../ui/PlainText';
import { HotkeyRows } from './HotkeyList';
import { TapCalibration } from './TapCalibration';
import {
  BUILTIN_ACTIONS,
  CALENDAR_MAX,
  CALENDAR_MIN,
  KEYS,
  actionLabel,
  bonjourPreset,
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
  type TriggersEvent,
  type TriggersState,
} from './triggersStore';

const invoke = tauriInvoke as Invoke;
const T = fr.triggers;
/** Longest rule label shown (the owner's own words for Ifa are at most 500 characters). */
export const RULE_LABEL_MAX = 120;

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

/**
 * « Déclencheurs »: the shortcuts group (the section's fixed rows, then the owner's hotkeys), taps and events.
 * `shortcuts` renders at once; the rest once the stored rules are read.
 */
export function TriggerSettings({ shortcuts }: { shortcuts: ReactNode }) {
  const [s, dispatch] = useReducer(reduceTriggers, initialTriggers);
  const [failed, setFailed] = useState(false);
  const testing = useRef(false);
  testing.current = s.testing;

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
      // Leaving the section ends a test in progress.
      if (testing.current) void invoke('taps_calibrate', { on: false }).catch(() => undefined);
    };
  }, []);

  const save = async (key: string, value: unknown): Promise<boolean> => {
    try {
      await invoke('settings_set', { key, value });
      setFailed(false);
      notifySave('saved');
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

  return (
    <>
      <SettingsGroup title={fr.settings.triggers.shortcuts} footer={fr.settings.triggers.shortcutsHint}>
        {shortcuts}
        {s.loaded && <HotkeyRows bindings={s.hotkeys} statuses={s.statuses} save={saveHotkeys} />}
      </SettingsGroup>
      {s.loaded ? (
        <>
          <TapsGroup s={s} dispatch={dispatch} save={save} saveTaps={saveTaps} />
          <EventsGroup events={s.events} folder={s.folder} dispatch={dispatch} />
        </>
      ) : (
        <p className="settings-status">{fr.prefs.loading}</p>
      )}
      {failed && (
        <p className="ui-error" role="alert">
          {T.saveFailed}
        </p>
      )}
    </>
  );
}

function TapsGroup({
  s,
  dispatch,
  save,
  saveTaps,
}: {
  s: TriggersState;
  dispatch: (ev: TriggersEvent) => void;
  save: (key: string, value: unknown) => Promise<boolean>;
  saveTaps: (b: TapBinding[]) => void;
}) {
  const t = T.taps;
  const [kind, setKind] = useState<TapPattern['kind']>('knock');
  const [count, setCount] = useState<2 | 3 | 4>(2);
  const [side, setSide] = useState<TapPattern['side']>('any');
  const [action, setAction] = useState<TriggerAction>({ kind: 'builtin', id: 'listen' });
  const [problem, setProblem] = useState<string | null>(null);
  const rows = s.taps.map((b) => ({ b, ...tapRow(b, s.sideAvailable) }));
  const add = () => {
    const pattern: TapPattern = kind === 'clap' ? { kind, count: 2, side: 'any' } : { kind, count, side: s.sideAvailable ? side : 'any' };
    addBinding({ id: newRuleId('tap', s.taps), pattern, action });
  };
  const addBinding = (b: TapBinding) => {
    const check = validateBinding('tap', b, s.taps);
    if (check !== 'ok') return setProblem(check === 'full' ? t.full : check === 'duplicate' ? t.duplicate : t.invalid);
    setProblem(null);
    saveTaps([...s.taps, b]);
  };
  const saveSensitivity = (e: { currentTarget: HTMLInputElement }) => void save(KEYS.sensitivity, Number(e.currentTarget.value));
  return (
    <SettingsGroup id="triggers.taps" title={t.title} footer={s.sideAvailable ? undefined : t.noSide}>
      <SettingRow
        id="triggers.taps_enabled"
        label={t.enable}
        hint={t.needsMic}
        control={<RowSwitch rowId="triggers.taps_enabled" checked={s.enabled} onChange={(on) => void save(KEYS.tapsEnabled, on).then((ok) => ok && dispatch({ kind: 'enabled', on }))} />}
      />
      <SettingRow
        id="triggers.taps_sensitivity"
        label={t.sensitivity}
        control={
          <span className="row-controls">
            <span className="ui-hint" aria-hidden="true">
              {t.low}
            </span>
            <input
              type="range"
              min={0}
              max={1}
              step={0.05}
              value={s.sensitivity}
              aria-labelledby="triggers.taps_sensitivity-label"
              onChange={(e) => dispatch({ kind: 'sensitivity', value: Number(e.target.value) })}
              onPointerUp={saveSensitivity}
              onKeyUp={saveSensitivity}
            />
            <span className="ui-hint" aria-hidden="true">
              {t.high}
            </span>
          </span>
        }
      />
      {rows.map(({ b, label, inactive }, i) => (
        <SettingRow
          key={b.id}
          // By position: two rules never share an anchor (search never targets these rows).
          id={`triggers.tap_${i}`}
          label={displayText(`${label} → ${actionLabel(b.action)}`, RULE_LABEL_MAX)}
          hint={inactive ? t.inactive : undefined}
          control={
            <Button variant="destructive" onClick={() => saveTaps(s.taps.filter((x) => x.id !== b.id))}>
              {fr.prefs.remove}
            </Button>
          }
        />
      ))}
      <SettingRow
        id="triggers.taps_add"
        label={t.add}
        hint={problem ?? undefined}
        control={
          <span className="row-controls">
            <select aria-label={t.kind} value={kind} onChange={(e) => setKind(e.target.value === 'clap' ? 'clap' : 'knock')}>
              <option value="knock">{t.kinds.knock}</option>
              <option value="clap">{t.kinds.clap}</option>
            </select>
            {kind === 'knock' && (
              <select aria-label={t.count} value={count} onChange={(e) => setCount(Number(e.target.value) as 2 | 3 | 4)}>
                {[2, 3, 4].map((n) => (
                  <option key={n} value={n}>
                    {n}
                  </option>
                ))}
              </select>
            )}
            {kind === 'knock' && s.sideAvailable && (
              <select aria-label={t.sideLabel} value={side} onChange={(e) => setSide(e.target.value as TapPattern['side'])}>
                {sideChoices(s.sideAvailable).map((c) => (
                  <option key={c} value={c}>
                    {t.side[c]}
                  </option>
                ))}
              </select>
            )}
          </span>
        }
      >
        <ActionPicker value={action} onChange={setAction} />
        <div className="actions actions-start">
          <Button variant="secondary" onClick={add}>
            {fr.prefs.add}
          </Button>
          <Button variant="plain" title={t.bonjour.hint} onClick={() => addBinding(bonjourPreset())}>
            {t.bonjour.add}
          </Button>
          <Button variant="plain" onClick={() => saveTaps(defaultTapBindings(s.sideAvailable))}>
            {t.reset}
          </Button>
          {rows.some((r) => r.inactive) && (
            <Button variant="plain" onClick={() => saveTaps(defaultTapBindings(false))}>
              {t.useSideless}
            </Button>
          )}
        </div>
      </SettingRow>
      <TapCalibration s={s} dispatch={dispatch} />
    </SettingsGroup>
  );
}

function EventsGroup({ events, folder, dispatch }: { events: Automation[]; folder: TriggersState['folder']; dispatch: (ev: TriggersEvent) => void }) {
  const E = T.events;
  const [calendar, setCalendar] = useState<ReturnType<typeof calendarCondition> | null>(null);
  const [pattern, setPattern] = useState('');
  const [fileWords, setFileWords] = useState('');
  const [minutes, setMinutes] = useState('10');
  const [title, setTitle] = useState('');
  const [calWords, setCalWords] = useState('');
  const [sent, setSent] = useState<'ok' | 'failed' | null>(null);
  const [deleting, setDeleting] = useState<Automation | null>(null);
  useEffect(() => {
    void Promise.all([
      invoke<unknown>('settings_get', { key: 'calendar.sources' }).catch(() => null),
      invoke<unknown>('settings_get', { key: 'privacy.sources' }).catch(() => null),
    ]).then(([sources, privacy]) => setCalendar(calendarCondition(sources, privacy)));
  }, []);
  const reload = () => invoke<{ items: Automation[] }>('automations_list').then((r) => dispatch({ kind: 'automations', items: r.items }));
  const act = (id: string, action: 'pause' | 'resume' | 'delete') =>
    invoke('automation_act', { id, action })
      .then(reload)
      .catch(() => undefined);
  const ask = (text: string | null) => {
    if (!text) return setSent('failed');
    void invoke('agent_ask', { text })
      .then(() => setSent('ok'))
      .catch(() => setSent('failed'));
  };
  const picked = folder?.ok && folder.path ? folder.path : null;
  const msg = folder ? folderMessage(folder) : null;
  return (
    <SettingsGroup id="triggers.events" title={E.title} footer={E.hint}>
      {events.length === 0 && <SettingRow id="triggers.events_empty" label={E.empty} control={null} />}
      {events.map((a, i) => (
        <SettingRow
          key={a.id}
          id={`triggers.event_${i}`}
          label={displayText(a.title, RULE_LABEL_MAX)}
          hint={a.state === 'paused' ? `${automationRow(a).when} — ${E.paused}` : automationRow(a).when}
          control={
            <span className="row-controls">
              <Button variant="secondary" size="small" onClick={() => void act(a.id, a.state === 'active' ? 'pause' : 'resume')}>
                {a.state === 'active' ? E.pause : E.resume}
              </Button>
              <Button variant="destructive" onClick={() => setDeleting(a)}>
                {E.delete}
              </Button>
            </span>
          }
        />
      ))}
      <SettingRow
        id="triggers.events_folder"
        label={E.folder.title}
        hint={E.folder.pickHint}
        // The macOS folder prompt only ever follows this click.
        control={
          <Button variant="secondary" onClick={() => void pickFolder(invoke).then(dispatch)}>
            {E.folder.pick}
          </Button>
        }
      >
        {msg?.text && (
          <p className={msg.error ? 'ui-error' : 'ui-hint'} aria-live="polite">
            <PlainText value={msg.text} max={Infinity} />
          </p>
        )}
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
              <Button variant="primary" disabled={!fileWords.trim()} onClick={() => ask(eventRequest({ kind: 'file', path: picked, pattern, instruction: fileWords }))}>
                {E.create}
              </Button>
            </div>
          </>
        )}
      </SettingRow>
      <SettingRow id="triggers.events_calendar" label={E.calendar.title} hint={calendar && !calendar.ok ? E.calendar[calendar.reason] : undefined} control={null}>
        <fieldset disabled={!calendar?.ok} className="plain">
          <div className="inline-form">
            <label className="field">
              {E.calendar.minutes}
              <input type="number" className="short" min={CALENDAR_MIN} max={CALENDAR_MAX} value={minutes} onChange={(e) => setMinutes(e.target.value)} />
            </label>
            <label className="field grow">
              {E.calendar.titleFilter}
              <input type="text" maxLength={80} value={title} onChange={(e) => setTitle(e.target.value)} />
            </label>
          </div>
          <label className="field">
            {E.instruction}
            <input type="text" maxLength={400} value={calWords} onChange={(e) => setCalWords(e.target.value)} />
          </label>
          <div className="actions actions-start">
            <Button
              variant="primary"
              disabled={!calWords.trim()}
              onClick={() => ask(eventRequest({ kind: 'calendar', minutes: Number(minutes), title, instruction: calWords }))}
            >
              {E.create}
            </Button>
          </div>
        </fieldset>
      </SettingRow>
      {sent && (
        <div>
          <p className={sent === 'ok' ? 'ui-hint' : 'ui-error'} aria-live="polite">
            {sent === 'ok' ? E.created : E.failed}
          </p>
        </div>
      )}
      {deleting && (
        <ConfirmDialog
          destructive
          title={fr.daily.panel.automations.confirmDelete}
          body={displayText(deleting.title, RULE_LABEL_MAX)}
          confirmLabel={E.delete}
          onCancel={() => setDeleting(null)}
          onConfirm={() => act(deleting.id, 'delete').finally(() => setDeleting(null))}
        />
      )}
    </SettingsGroup>
  );
}
