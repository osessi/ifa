import { useCallback, useLayoutEffect, useReducer, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { Alert } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { INITIAL_DAILY, automationActArgs, noticeIdOf, reduceDaily, snoozeChoices, visibleAlerts, type SnoozeChoice } from './dailyStore';
import { useDailyEvents } from './useDailyEvents';

const time = new Intl.DateTimeFormat('fr-FR', { hour: '2-digit', minute: '2-digit' });
export const formatTime = (ms: number): string => time.format(ms);

function snoozeLabel(c: SnoozeChoice, now: Date): string {
  if (c.key === 'evening' && new Date(c.at).getDate() !== now.getDate()) return fr.daily.snooze.eveningTomorrow;
  return fr.daily.snooze[c.key];
}

/** « Plus tard » choices; each one snoozes the reminder until its time. */
export function SnoozeChoices({ onPick, onCancel }: { onPick: (minutes: number) => void; onCancel: () => void }) {
  const now = new Date();
  return (
    <div className="daily-actions" role="group" aria-label={fr.daily.panel.later}>
      {snoozeChoices(now).map((c) => (
        <button key={c.key} type="button" className="btn" onClick={() => onPick(c.minutes)}>
          {snoozeLabel(c, now)}
        </button>
      ))}
      <button type="button" className="link" onClick={onCancel}>
        {fr.daily.panel.cancel}
      </button>
    </div>
  );
}

function Card({ alert, onClose }: { alert: Alert; onClose: () => void }) {
  const [snoozing, setSnoozing] = useState(false);
  const act = (action: 'done' | 'snooze', minutes?: number) => {
    if (!alert.reminderId) return;
    void invoke('reminder_act', { id: alert.reminderId, action, minutes }).catch(() => undefined);
  };
  const has = (a: Alert['actions'][number]) => alert.actions.includes(a);
  return (
    <article className="alert-card" data-type={alert.type} data-late={alert.late}>
      <header className="alert-head">
        <span className="muted">{fr.daily.alert.type[alert.type]}</span>
        {alert.late && <span className="tag tag-warn">{fr.daily.alert.late}</span>}
        <span className="muted alert-time">{formatTime(alert.at)}</span>
      </header>
      <p className="alert-title">{alert.title}</p>
      {alert.body && <p className="alert-body">{alert.body}</p>}
      {snoozing ? (
        <SnoozeChoices
          onPick={(m) => {
            setSnoozing(false);
            act('snooze', m);
          }}
          onCancel={() => setSnoozing(false)}
        />
      ) : (
        // No default button and no Enter shortcut: « C’est fait » needs a deliberate click.
        <div className="daily-actions">
          {has('dismiss') && (
            <button type="button" className="btn" onClick={onClose}>
              {fr.daily.alert.dismiss}
            </button>
          )}
          {has('open_panel') && (
            <button
              type="button"
              className="btn"
              onClick={() => {
                void invoke('panel_toggle', { show: true }).catch(() => undefined);
                onClose();
              }}
            >
              {fr.daily.alert.openPanel}
            </button>
          )}
          {has('run_now') && alert.automationId && (
            <button
              type="button"
              className="btn"
              onClick={() => {
                void invoke(...automationActArgs(alert.automationId!, 'run_now')).catch(() => undefined);
                onClose();
              }}
            >
              {fr.daily.alert.runNow}
            </button>
          )}
          {has('mute') && noticeIdOf(alert) && (
            <button
              type="button"
              className="btn"
              onClick={() => {
                void invoke('notice_mute', { id: noticeIdOf(alert) }).catch(() => undefined);
                onClose();
              }}
            >
              {fr.daily.alert.mute}
            </button>
          )}
          {has('snooze') && alert.reminderId && (
            <button type="button" className="btn" onClick={() => setSnoozing(true)}>
              {fr.daily.panel.later}
            </button>
          )}
          {has('done') && alert.reminderId && (
            <button type="button" className="btn btn-primary" onClick={() => act('done')}>
              {fr.daily.panel.done}
            </button>
          )}
        </div>
      )}
    </article>
  );
}

/**
 * Alerts window (never focused): up to three cards, newest first. A card leaves when the brain
 * closes it (`alert_closed`, e.g. after « C’est fait ») or when the owner closes it here.
 */
export function Alerts() {
  const [state, dispatch] = useReducer(reduceDaily, INITIAL_DAILY);
  useDailyEvents(dispatch);
  const list = useRef<HTMLDivElement>(null);
  const cards = visibleAlerts(state);

  // The window follows its cards; with none left it hides.
  const fit = useCallback(() => {
    const h = cards.length === 0 ? 0 : (list.current?.scrollHeight ?? 0);
    void invoke('alerts_fit', { height: h }).catch(() => undefined);
  }, [cards.length]);
  useLayoutEffect(() => {
    fit();
    const el = list.current;
    if (!el) return;
    const observer = new ResizeObserver(fit);
    observer.observe(el);
    return () => observer.disconnect();
  }, [fit, state.alerts]);

  return (
    <div className="alerts" ref={list}>
      {cards.map((a) => (
        <Card key={a.id} alert={a} onClose={() => dispatch({ kind: 'alert_closed', id: a.id, reason: 'dismissed' })} />
      ))}
    </div>
  );
}
