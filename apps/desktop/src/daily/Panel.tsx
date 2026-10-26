import { useCallback, useEffect, useId, useReducer, useRef, useState, type FormEvent, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import type { Automation, DailyEvent, DndState, PanelSnapshot, Recap, RecapEntry, Reminder } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { Badge } from '../ui/Badge';
import { Button } from '../ui/Button';
import { Icon } from '../ui/Icon';
import { PlainText } from '../ui/PlainText';
import { displayText } from '../graph/text';
import {
  INITIAL_DAILY,
  automationActArgs,
  automationRow,
  dndChoiceOf,
  dndChoices,
  muteChoices,
  unavailableFix,
  panelReminders,
  reduceDaily,
  type AutomationAction,
  type DailyUiState,
  type MuteChoice,
} from './dailyStore';
import { SnoozeChoices, formatTime } from './Alerts';
import { useDailyEvents } from './useDailyEvents';
import './daily.css';

const day = new Intl.DateTimeFormat('fr-FR', { day: 'numeric', month: 'short' });
const dayTime = new Intl.DateTimeFormat('fr-FR', { weekday: 'short', day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' });
const label = (table: Record<string, string>, key: string): string => (Object.hasOwn(table, key) ? table[key]! : key);
const sourceLabel = (id: string) => label(fr.daily.sources, id);

type Action = DailyEvent | { kind: 'fresh' };
const reducer = (s: DailyUiState, a: Action): DailyUiState => (a.kind === 'fresh' ? { ...s, stale: false } : reduceDaily(s, a));

/** Any panel command; a failure shows the panel's error line. */
function useCommand(onFail: () => void) {
  return useCallback(
    async <T,>(cmd: string, args?: Record<string, unknown>): Promise<T | undefined> => {
      try {
        return await invoke<T>(cmd, args);
      } catch {
        onFail();
        return undefined;
      }
    },
    [onFail],
  );
}

/** « Ne pas déranger » as a row of big pills; the active one is filled with the accent. */
export function DndControl({ dnd, onSet }: { dnd: DndState | null; onSet: (until: number | null) => void }) {
  const now = new Date();
  const active = dndChoiceOf(dnd?.until, now);
  const status = dnd?.auto
    ? fr.daily.dnd.auto[dnd.auto]
    : active !== 'off'
      ? fmt(fr.daily.dnd.until, { time: formatTime(dnd!.until!) })
      : null;
  const choices = dndChoices(now);
  const pills = useRef<HTMLDivElement>(null);
  const labelId = useId();
  const onKeyDown = (e: ReactKeyboardEvent) => {
    const step = ({ ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 } as Record<string, number>)[e.key];
    if (!step) return;
    e.preventDefault();
    const at = choices.findIndex((c) => c.key === active);
    const next = (at + step + choices.length) % choices.length;
    onSet(choices[next]!.until);
    pills.current?.querySelectorAll<HTMLButtonElement>('[role="radio"]')[next]?.focus();
  };
  return (
    <div className="dnd">
      <span className="dnd-label" id={labelId}>
        <Icon name="moon" size={14} />
        {fr.daily.dnd.label}
      </span>
      <div ref={pills} className="dnd-pills" role="radiogroup" aria-labelledby={labelId} onKeyDown={onKeyDown}>
        {choices.map((c) => (
          <button
            key={c.key}
            type="button"
            role="radio"
            className="dnd-pill"
            aria-checked={c.key === active}
            tabIndex={c.key === active ? 0 : -1}
            onClick={() => c.key !== active && onSet(c.until)}
          >
            {fr.daily.dnd.choices[c.key]}
          </button>
        ))}
      </div>
      {status && <p className="hint">{status}</p>}
    </div>
  );
}

function ReminderRow({ r, run }: { r: Reminder; run: (id: string, action: string, minutes?: number) => void }) {
  const [snoozing, setSnoozing] = useState(false);
  const ringing = r.state === 'ringing';
  return (
    <li className="daily-row" data-ringing={ringing}>
      <div className="daily-row-main">
        <span className="daily-title">
          <PlainText value={r.title} />
        </span>
        <span className="muted">
          {dayTime.format(r.dueAt)}
          {(r.late || r.state === 'missed') && <Badge tone="warn">{fr.daily.panel.late}</Badge>}
          {ringing && <Badge tone="accent">{fr.daily.panel.ringing}</Badge>}
        </span>
      </div>
      {snoozing ? (
        <SnoozeChoices
          onPick={(m) => {
            setSnoozing(false);
            run(r.id, 'snooze', m);
          }}
          onCancel={() => setSnoozing(false)}
        />
      ) : (
        <div className="daily-actions">
          <Button variant="secondary" size="small" onClick={() => run(r.id, 'done')}>
            {fr.daily.panel.done}
          </Button>
          <Button variant="secondary" size="small" onClick={() => setSnoozing(true)}>
            {fr.daily.panel.later}
          </Button>
          <Button variant="destructive" onClick={() => run(r.id, 'cancel')}>
            {fr.daily.panel.remove}
          </Button>
        </div>
      )}
    </li>
  );
}

const AUTOMATION_LABELS: Record<Exclude<AutomationAction, 'delete'>, string> = {
  pause: fr.daily.panel.automations.pause,
  resume: fr.daily.panel.automations.resume,
  run_now: fr.daily.panel.automations.runNow,
};

/** One automation: its words stay in the brain; the row shows the title, when, state and last run as plain text. */
function AutomationRowView({ a, run }: { a: Automation; run: (action: AutomationAction) => void }) {
  // Deleting takes a second, deliberate click; no button is a form default, so Enter never deletes.
  const [confirming, setConfirming] = useState(false);
  const row = automationRow(a);
  return (
    <li className="daily-row">
      <div className="daily-row-main">
        <span className="daily-title">
          <PlainText value={a.title} />
        </span>
        <span className="muted">
          {row.when}
          {a.state === 'paused' && <Badge tone="warn">{row.state}</Badge>}
        </span>
      </div>
      {row.last && <p className="hint">{row.last}</p>}
      {row.sends && <p className="hint">{row.sends}</p>}
      {confirming ? (
        <div className="daily-actions" role="group" aria-label={fr.daily.panel.automations.confirmDelete}>
          <span className="hint">{fr.daily.panel.automations.confirmDelete}</span>
          <Button
            variant="destructive"
            onClick={() => {
              setConfirming(false);
              run('delete');
            }}
          >
            {fr.daily.panel.automations.confirmDeleteYes}
          </Button>
          <Button variant="plain" size="small" onClick={() => setConfirming(false)}>
            {fr.daily.panel.cancel}
          </Button>
        </div>
      ) : (
        <div className="daily-actions">
          {row.actions.map((action) =>
            action === 'delete' ? (
              <Button key={action} variant="destructive" onClick={() => setConfirming(true)}>
                {fr.daily.panel.automations.delete}
              </Button>
            ) : (
              <Button variant="secondary" size="small" key={action} onClick={() => run(action)}>
                {AUTOMATION_LABELS[action]}
              </Button>
            ),
          )}
        </div>
      )}
    </li>
  );
}

function NewReminder({ onAdd }: { onAdd: (title: string, at: number) => Promise<boolean> }) {
  const [title, setTitle] = useState('');
  const [when, setWhen] = useState('');
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    const at = new Date(when).getTime();
    if (!title.trim() || !Number.isFinite(at)) return;
    if (await onAdd(title, at)) {
      setTitle('');
      setWhen('');
    }
  };
  return (
    <form className="daily-add" onSubmit={(e) => void submit(e)}>
      <input value={title} maxLength={200} placeholder={fr.daily.panel.newReminder} aria-label={fr.daily.panel.newReminder} onChange={(e) => setTitle(e.target.value)} />
      <input type="datetime-local" value={when} aria-label={fr.daily.panel.newReminderAt} onChange={(e) => setWhen(e.target.value)} />
      <button type="submit" className="ui-btn" data-variant="secondary" data-size="small">
        {fr.daily.panel.add}
      </button>
    </form>
  );
}

function NewTask({ onAdd }: { onAdd: (title: string, dueAt: number | undefined) => Promise<boolean> }) {
  const [title, setTitle] = useState('');
  const [due, setDue] = useState('');
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!title.trim()) return;
    // A due date means the end of that day.
    const dueAt = due ? new Date(`${due}T23:59`).getTime() : undefined;
    if (await onAdd(title, dueAt)) {
      setTitle('');
      setDue('');
    }
  };
  return (
    <form className="daily-add" onSubmit={(e) => void submit(e)}>
      <input value={title} maxLength={200} placeholder={fr.daily.panel.newTask} aria-label={fr.daily.panel.newTask} onChange={(e) => setTitle(e.target.value)} />
      <input type="date" value={due} aria-label={fr.daily.panel.taskDue} onChange={(e) => setDue(e.target.value)} />
      <button type="submit" className="ui-btn" data-variant="secondary" data-size="small">
        {fr.daily.panel.add}
      </button>
    </form>
  );
}

function RecapEntryRow({ entry, onMute }: { entry: RecapEntry; onMute: (mute: MuteChoice) => Promise<boolean> }) {
  const [choosing, setChoosing] = useState(false);
  const [muted, setMuted] = useState(false);
  const choices = muteChoices(entry);
  const pick = async (mute: MuteChoice) => {
    setChoosing(false);
    if (await onMute(mute)) setMuted(true);
  };
  return (
    <li className="daily-row">
      <div className="daily-row-main">
        <span className="daily-title">
          <PlainText value={entry.title} />
        </span>
        <span className="muted">
          {entry.from && (
            <>
              <PlainText value={entry.from} max={80} />
              {' · '}
            </>
          )}
          {formatTime(entry.at)}
        </span>
      </div>
      {entry.detail && (
        <p className="daily-detail">
          <PlainText value={entry.detail} max={600} />
        </p>
      )}
      {muted ? (
        <p className="hint">{fr.daily.panel.muteDone}</p>
      ) : choosing ? (
        // The owner picks how broad the rule is: this second click is the confirmation.
        <div className="daily-actions" role="group" aria-label={fr.daily.panel.mute}>
          {choices.includes('sender') && entry.from && (
            <Button variant="secondary" size="small" onClick={() => void pick('sender')}>
              {fmt(fr.daily.panel.muteSender, { sender: entry.from })}
            </Button>
          )}
          {choices.includes('category') && (
            <Button variant="secondary" size="small" onClick={() => void pick('category')}>
              {fmt(fr.daily.panel.muteCategory, { category: label(fr.daily.categories, entry.category) })}
            </Button>
          )}
          <Button variant="secondary" size="small" onClick={() => void pick('source')}>
            {fmt(fr.daily.panel.muteSource, { source: sourceLabel(entry.sourceId) })}
          </Button>
          <Button variant="plain" size="small" onClick={() => setChoosing(false)}>
            {fr.daily.panel.cancel}
          </Button>
        </div>
      ) : (
        choices.length > 0 && (
          <Button variant="plain" size="small" onClick={() => setChoosing(true)}>
            {fr.daily.panel.mute}
          </Button>
        )
      )}
    </li>
  );
}

function RecapSection({ recap, onMute }: { recap: Recap | null; onMute: (entryId: string, mute: MuteChoice) => Promise<boolean> }) {
  if (!recap) return <p className="hint">{fr.daily.panel.recapNone}</p>;
  const groups = new Map<string, RecapEntry[]>();
  for (const e of recap.entries) groups.set(e.sourceId, [...(groups.get(e.sourceId) ?? []), e]);
  const missing = recap.sources.filter((s) => s.status !== 'ok');
  return (
    <>
      <p className="hint">{fmt(fr.daily.panel.recapAt, { time: formatTime(recap.createdAt) })}</p>
      {[...groups].map(([source, entries]) => (
        <div key={source} className="daily-group">
          <h4>{sourceLabel(source)}</h4>
          <ul className="daily-list">
            {entries.map((e) => (
              <RecapEntryRow key={e.id} entry={e} onMute={(mute) => onMute(e.id, mute)} />
            ))}
          </ul>
        </div>
      ))}
      {missing.length > 0 && (
        <ul className="daily-list">
          {missing.map((s) => {
            const fix = unavailableFix(s.id, s.reason);
            return (
              <li key={s.id} className="daily-row daily-row-main">
                <span>{sourceLabel(s.id)}</span>
                <span className="muted">{label(fr.daily.unavailable, s.reason ?? s.status)}</span>
                {fix && (
                  <Button
                    variant="plain"
                    size="small"
                    aria-label={fmt(fr.daily.unavailable.fixFor, { source: sourceLabel(s.id) })}
                    onClick={() => void invoke('settings_open', { anchor: fix }).catch(() => undefined)}
                  >
                    {fr.daily.unavailable.fix}
                  </Button>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </>
  );
}

function Section({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <section className="daily-section">
      <h3>{title}</h3>
      {children}
    </section>
  );
}

/**
 * Daily panel beside the orb: reminders (ringing first), tasks, running jobs, the action feed,
 * the last recap and do-not-disturb. All text is shown as plain text; nothing here is spoken.
 */
export function Panel() {
  const [daily, dispatch] = useReducer(reducer, { ...INITIAL_DAILY, stale: true });
  const [snap, setSnap] = useState<PanelSnapshot | null>(null);
  // « Tout afficher »: every active reminder instead of the snapshot's ringing + next 20.
  const [expanded, setExpanded] = useState(false);
  const [all, setAll] = useState<Reminder[] | null>(null);
  const [recap, setRecap] = useState<Recap | null>(null);
  const [automations, setAutomations] = useState<Automation[]>([]);
  const [failed, setFailed] = useState(false);
  const onFail = useCallback(() => setFailed(true), []);
  const cmd = useCommand(onFail);
  useDailyEvents(dispatch);

  const refresh = useCallback(async () => {
    const s = await cmd<PanelSnapshot>('panel_snapshot');
    if (!s) return;
    setFailed(false);
    setSnap(s);
    dispatch({ kind: 'dnd', dnd: s.dnd });
    if (expanded) {
      const r = await cmd<{ items: Reminder[] }>('reminders_list');
      if (r) setAll(r.items);
    }
    const autos = await cmd<{ items: Automation[] }>('automations_list');
    if (autos) setAutomations(autos.items);
    if (s.lastRecapId) {
      const r = await cmd<{ recap: Recap | null }>('recap_get', { id: s.lastRecapId });
      if (r) setRecap(r.recap);
    } else setRecap(null);
  }, [cmd, expanded]);

  useEffect(() => {
    if (!daily.stale) return;
    dispatch({ kind: 'fresh' });
    void refresh();
  }, [daily.stale, refresh]);

  // Shown again from the orb: fresh data, and Escape hides it.
  useEffect(() => {
    const unlisten = getCurrentWindow().onFocusChanged(({ payload: focused }) => {
      if (focused) void refresh();
    });
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') void invoke('panel_toggle', { show: false }).catch(() => undefined);
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
      void unlisten.then((f) => f());
    };
  }, [refresh]);

  const act = (id: string, action: string, minutes?: number) => void cmd('reminder_act', { id, action, minutes });
  useEffect(() => {
    if (expanded) void refresh();
  }, [expanded, refresh]);
  const reminders = panelReminders((expanded ? all : null) ?? snap?.reminders ?? []);
  const close = () => void invoke('panel_toggle', { show: false }).catch(() => undefined);

  return (
    <div className="daily-panel">
      <header className="daily-panel-head">
        <h2>{fr.daily.panel.title}</h2>
        <Button variant="plain" size="small" aria-label={fr.daily.panel.close} onClick={close}>
          <Icon name="x" size={14} />
        </Button>
      </header>
      <DndControl dnd={daily.dnd} onSet={(until) => void cmd('dnd_set', { until })} />
      <main className="daily-panel-body">
        {failed && <p className="note note-error">{fr.daily.panel.failed}</p>}

        <Section title={fr.daily.panel.reminders}>
          {reminders.length === 0 ? (
            <p className="hint">{fr.daily.panel.empty}</p>
          ) : (
            <ul className="daily-list">
              {reminders.map((r) => (
                <ReminderRow key={r.id} r={r} run={act} />
              ))}
            </ul>
          )}
          {!expanded && snap && snap.reminders.length > 0 && (
            <Button variant="plain" size="small" onClick={() => setExpanded(true)}>
              {fr.daily.panel.showAll}
            </Button>
          )}
          <NewReminder onAdd={async (title, at) => (await cmd('reminder_create', { title, at })) !== undefined} />
        </Section>

        <Section title={fr.daily.panel.tasks}>
          <ul className="daily-list">
            {(snap?.tasks ?? []).map((t) => (
              <li key={t.id} className="daily-row daily-task">
                <label className="check">
                  <input type="checkbox" checked={t.status === 'done'} onChange={(e) => void cmd('task_update', { id: t.id, patch: { status: e.target.checked ? 'done' : 'open' } })} />
                  <span className="daily-title">
                    <PlainText value={t.title} />
                  </span>
                </label>
                {t.dueAt !== null && <span className="muted">{fmt(fr.daily.panel.dueOn, { date: day.format(t.dueAt) })}</span>}
                <Button variant="destructive" size="small" aria-label={fmt(fr.daily.panel.removeTask, { title: displayText(t.title, 200) })} onClick={() => void cmd('task_remove', { id: t.id })}>
                  <Icon name="x" size={14} />
                </Button>
              </li>
            ))}
          </ul>
          <NewTask onAdd={async (title, dueAt) => (await cmd('task_add', { title, dueAt })) !== undefined} />
          {/* Meeting notes and their proposed tasks (the core asks for the memory's unlock first). */}
          <Button variant="plain" size="small" onClick={() => void invoke('meetings_open').catch(() => undefined)}>
            {fr.meetings.open}
          </Button>
        </Section>

        <Section title={fr.daily.panel.automations.title}>
          {automations.length === 0 ? (
            <p className="hint">{fr.daily.panel.automations.empty}</p>
          ) : (
            <ul className="daily-list">
              {automations.map((a) => (
                <AutomationRowView key={a.id} a={a} run={(action) => void cmd(...automationActArgs(a.id, action))} />
              ))}
            </ul>
          )}
        </Section>

        <Section title={fr.daily.panel.jobs}>
          {(snap?.jobs ?? []).length === 0 ? (
            <p className="hint">{fr.daily.panel.empty}</p>
          ) : (
            <ul className="daily-list">
              {snap!.jobs.map((j) => (
                <li key={j.id} className="daily-row daily-row-main">
                  <span className="daily-title">
                    <PlainText value={j.label} max={120} />
                  </span>
                  <span className="muted">{fmt(fr.daily.panel.since, { time: formatTime(j.startedAt) })}</span>
                </li>
              ))}
            </ul>
          )}
        </Section>

        <Section title={fr.daily.panel.actions}>
          {(snap?.actions ?? []).length === 0 ? (
            <p className="hint">{fr.daily.panel.empty}</p>
          ) : (
            <ul className="daily-list">
              {snap!.actions.map((a, i) => (
                <li key={`${a.at}-${i}`} className="daily-row daily-row-main">
                  <span className="daily-title">
                    <PlainText value={a.summary} />
                  </span>
                  <span className="muted">
                    {formatTime(a.at)}
                    {a.status !== 'ok' && <Badge tone="warn">{fr.daily.panel.status[a.status]}</Badge>}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </Section>

        <Section title={fr.daily.panel.recap}>
          <RecapSection
            recap={recap}
            onMute={async (entryId, mute) => recap !== null && (await cmd<boolean>('recap_feedback', { recapId: recap.id, entryId, mute })) === true}
          />
        </Section>
      </main>
    </div>
  );
}
