import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { DndControl } from './Panel';
import {
  NOTICE_CHANNELS,
  loadDaily,
  noticeRows,
  parseQuietApps,
  recapRows,
  requestCalendarAccess,
  saveDaily,
  serialUpdater,
  snoozeLabel,
  toggleCalendar,
  validateFirstName,
  validateHomeCity,
  type CalendarChoice,
  type CalendarStatus,
  type DailyField,
  type DailyValues,
  type Invoke,
} from './settingsLogic';

const invoke = tauriInvoke as Invoke;
const t = fr.prefs.daily;
const n = fr.prefs.notify;
const label = (table: Record<string, string>, key: string) => (Object.hasOwn(table, key) ? table[key]! : key);
const record = (raw: unknown) => (typeof raw === 'object' && raw !== null && !Array.isArray(raw) ? (raw as Record<string, unknown>) : {});
const PREALERTS = [0, 5, 10, 15, 30, 60];
const REPEATS = [5, 10, 15, 30, 60];

/** « Au quotidien » settings: you, recap, calendar and reminders (`daily`), or the notifications group. */
export function DailySettings({ part = 'daily' }: { part?: 'daily' | 'notifications' }) {
  const [v, setV] = useState<DailyValues | null>(null);
  const [flash, setFlash] = useState<'saved' | 'failed' | null>(null);
  const [nameBad, setNameBad] = useState(false);
  const [cityBad, setCityBad] = useState(false);
  const [asking, setAsking] = useState(false);
  const savers = useRef(new Map<DailyField, ReturnType<typeof serialUpdater<unknown>>>());
  const [quietText, setQuietText] = useState('');
  const [quietBad, setQuietBad] = useState<string[]>([]);

  useEffect(() => {
    void loadDaily(invoke).then((loaded) => {
      setV(loaded);
      setQuietText((loaded.quietApps ?? []).join('\n'));
    });
  }, []);

  // The permission may change in System Settings: read again when the window comes back, never polled.
  const refreshCalendar = useCallback(() => {
    void invoke<CalendarStatus>('calendar_status')
      .then((calendarStatus) => setV((s) => (s ? { ...s, calendarStatus } : s)))
      .catch(() => undefined);
  }, []);
  useEffect(() => {
    const off = getCurrentWindow().onFocusChanged(({ payload }) => payload && refreshCalendar());
    return () => void off.then((f) => f());
  }, [refreshCalendar]);

  if (!v) return <p className="muted">{fr.prefs.loading}</p>;

  const done = (ok: boolean) => setFlash(ok ? 'saved' : 'failed');
  type Saved = Exclude<DailyField, 'dndUntil'> & keyof DailyValues;
  // One queue per setting: each save starts from the last saved value, so quick clicks never lose a change.
  const update = <K extends Saved>(field: K, change: (cur: DailyValues[K]) => DailyValues[K]) => {
    let run = savers.current.get(field);
    if (!run) {
      run = serialUpdater<unknown>(v[field], (next) => saveDaily(invoke, field, next));
      savers.current.set(field, run);
    }
    run(change as (cur: unknown) => unknown).then(
      (next) => {
        setV((s) => (s ? { ...s, [field]: next } : s));
        done(true);
      },
      () => done(false),
    );
  };
  const save = <K extends Saved>(field: K, value: DailyValues[K]) => {
    setV((s) => (s ? { ...s, [field]: value } : s));
    update(field, () => value);
  };
  const saveNameCity = () => {
    const name = validateFirstName(v.firstName);
    const city = validateHomeCity(v.homeCity);
    setNameBad(name === null);
    setCityBad(city === null);
    if (name === null || city === null) return;
    Promise.all([saveDaily(invoke, 'firstName', name || null), saveDaily(invoke, 'homeCity', city || null)]).then(
      () => done(true),
      () => done(false),
    );
  };
  const tick = (choice: CalendarChoice, on: boolean) => update('calendarSources', (cur) => toggleCalendar(cur, choice, on));
  // One request at a time: the button stays disabled until macOS answers.
  const askCalendar = () => {
    setAsking(true);
    requestCalendarAccess(invoke)
      .then((calendarStatus) => setV((s) => (s ? { ...s, calendarStatus } : s)))
      .catch(() => done(false))
      .finally(() => setAsking(false));
  };
  const saveQuietApps = () => {
    const { ids, bad } = parseQuietApps(quietText);
    setQuietBad(bad);
    if (bad.length) return;
    save('quietApps', ids);
  };

  return (
    <div className="prefs-page">
      {flash && (
        <p className={flash === 'saved' ? 'flash' : 'flash flash-error'} role="status">
          {flash === 'saved' ? fr.prefs.saved : fr.prefs.saveFailed}
        </p>
      )}

      {part === 'daily' && (
        <>
          <section className="group" id="daily.you">
            <h3>{t.you}</h3>
            <div className="inline-form">
              <label className="field grow">
                <span>{t.firstName}</span>
                <input type="text" value={v.firstName} maxLength={40} aria-invalid={nameBad} onChange={(e) => setV({ ...v, firstName: e.target.value })} />
              </label>
              <label className="field grow">
                <span>{t.homeCity}</span>
                <input type="text" value={v.homeCity} maxLength={80} aria-invalid={cityBad} onChange={(e) => setV({ ...v, homeCity: e.target.value })} />
              </label>
              <button type="button" className="btn" onClick={saveNameCity}>
                {fr.prefs.save}
              </button>
            </div>
            {nameBad && <p className="note note-error">{t.firstNameInvalid}</p>}
            {cityBad && <p className="note note-error">{t.homeCityInvalid}</p>}
            <p className="hint">{t.homeCityHint}</p>
            <label className="check" id="daily.greeting">
              <input type="checkbox" checked={v.greeting} onChange={(e) => save('greeting', e.target.checked)} />
              <span>{t.greeting}</span>
            </label>
          </section>

          <section className="group" id="daily.recap">
            <h3>{t.recap.title}</h3>
            <label className="check">
              <input type="checkbox" checked={v.recapEnabled} onChange={(e) => save('recapEnabled', e.target.checked)} />
              <span>{t.recap.enabled}</span>
            </label>
            <div className="inline-form">
              <label className="field">
                <span>{t.recap.dayStart}</span>
                <input type="time" value={v.dayStart} onChange={(e) => /^\d\d:\d\d$/.test(e.target.value) && save('dayStart', e.target.value)} />
              </label>
              <label className="field">
                <span>{t.recap.spokenMax}</span>
                <select value={v.spokenMax} onChange={(e) => save('spokenMax', Number(e.target.value))}>
                  {[0, 1, 2, 3, 4, 5, 6, 8, 10].map((k) => (
                    <option key={k} value={k}>
                      {k}
                    </option>
                  ))}
                </select>
              </label>
            </div>
            <p className="hint">{t.recap.sources}</p>
            {recapRows({ recapSources: v.recapSources, calendarSources: v.calendarSources, homeCity: v.homeCity.trim() || null, policies: v.privacy }).map((r) => (
              <label key={r.id} className="check">
                <input
                  type="checkbox"
                  checked={r.on}
                  onChange={(e) => {
                    const on = e.target.checked;
                    update('recapSources', (cur) => ({ ...record(cur), [r.id]: on }));
                  }}
                />
                <span>{label(fr.daily.sources, r.id)}</span>
                {r.note && <span className="hint">{t.recap.notes[r.note]}</span>}
              </label>
            ))}
          </section>

          <section className="group" id="daily.calendar">
            <h3>{t.calendar.title}</h3>
            <p className="hint">{t.calendar.hint}</p>
            <label className="check">
              <input type="checkbox" checked={v.calendarSources.includes('macos')} onChange={(e) => tick('macos', e.target.checked)} />
              <span>{t.calendar.macos}</span>
            </label>
            <p className="hint">{t.calendar.macosHint}</p>
            {v.calendarSources.includes('macos') && (
              <>
                <p className="hint">{t.calendar.status[v.calendarStatus]}</p>
                {v.calendarStatus === 'not_determined' && (
                  <button type="button" className="btn" disabled={asking} onClick={askCalendar}>
                    {t.calendar.request}
                  </button>
                )}
              </>
            )}
            <label className="check">
              <input type="checkbox" checked={v.calendarSources.includes('google_web')} onChange={(e) => tick('google_web', e.target.checked)} />
              <span>{t.calendar.googleWeb}</span>
            </label>
            <p className="hint">{t.calendar.googleWebHint}</p>
          </section>

          <section className="group" id="daily.reminders">
            <h3>{t.reminders.title}</h3>
            <div className="inline-form">
              <label className="field">
                <span>{t.reminders.prealert}</span>
                <select value={v.prealert} onChange={(e) => save('prealert', Number(e.target.value))}>
                  {PREALERTS.map((m) => (
                    <option key={m} value={m}>
                      {snoozeLabel(m)}
                    </option>
                  ))}
                </select>
              </label>
              <label className="field">
                <span>{t.reminders.channel}</span>
                <select value={v.channel} onChange={(e) => save('channel', e.target.value as DailyValues['channel'])}>
                  {(['both', 'bubble', 'voice'] as const).map((c) => (
                    <option key={c} value={c}>
                      {t.reminders.channels[c]}
                    </option>
                  ))}
                </select>
              </label>
              <label className="field">
                <span>{t.reminders.repeat}</span>
                <select value={v.repeatMin} onChange={(e) => save('repeatMin', Number(e.target.value))}>
                  {REPEATS.map((m) => (
                    <option key={m} value={m}>
                      {snoozeLabel(m)}
                    </option>
                  ))}
                </select>
              </label>
            </div>
            <label className="check">
              <input type="checkbox" checked={v.maxRepeats === null} onChange={(e) => save('maxRepeats', e.target.checked ? null : 3)} />
              <span>{t.reminders.untilDone}</span>
            </label>
            {v.maxRepeats !== null && (
              <label className="field">
                <span>{t.reminders.maxRepeats}</span>
                <select className="short" value={v.maxRepeats} onChange={(e) => save('maxRepeats', Number(e.target.value))}>
                  {[1, 2, 3, 5, 10].map((k) => (
                    <option key={k} value={k}>
                      {k}
                    </option>
                  ))}
                </select>
              </label>
            )}
          </section>
        </>
      )}

      {part === 'notifications' && (
        <section className="group" id="notifications.channels">
          <h3>{n.title}</h3>
          <p className="hint">{n.hint}</p>
          {noticeRows(v.notifySources).map((r) => (
            <div key={r.source} className="role-row">
              <label className="role-label" htmlFor={`notify-${r.source}`}>
                {label(fr.daily.sources, r.source)}
              </label>
              <div className="role-body">
                <select
                  id={`notify-${r.source}`}
                  value={r.channel}
                  onChange={(e) => {
                    const channel = e.target.value;
                    update('notifySources', (cur) => ({ ...record(cur), [r.source]: channel }));
                  }}
                >
                  {NOTICE_CHANNELS.map((c) => (
                    <option key={c} value={c}>
                      {n.channels[c]}
                    </option>
                  ))}
                </select>
                {r.source === 'whatsapp' && <p className="hint">{n.intrusive}</p>}
              </div>
            </div>
          ))}
          <label className="check" id="notifications.quiet">
            <input type="checkbox" checked={v.autoQuiet} onChange={(e) => save('autoQuiet', e.target.checked)} />
            <span>{n.autoQuiet}</span>
          </label>
          <p className="hint">{n.autoQuietHint}</p>
          <label className="field">
            <span>{n.quietApps}</span>
            <textarea rows={3} value={quietText} spellCheck={false} onChange={(e) => setQuietText(e.target.value)} />
          </label>
          <p className="hint">{n.quietAppsHint}</p>
          {quietBad.length > 0 && <p className="note note-error">{fmt(n.quietAppsInvalid, { ids: quietBad.join(', ') })}</p>}
          <div className="actions actions-start">
            <button type="button" className="btn" onClick={saveQuietApps}>
              {fr.prefs.save}
            </button>
          </div>
          <div id="notifications.dnd">
            <DndControl
              dnd={{ until: v.dndUntil, auto: null }}
              onSet={(until) => {
                invoke('dnd_set', { until }).then(
                  () => {
                    setV((s) => (s ? { ...s, dndUntil: until } : s));
                    done(true);
                  },
                  () => done(false),
                );
              }}
            />
          </div>
        </section>
      )}
    </div>
  );
}
