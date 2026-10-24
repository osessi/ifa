import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { Button } from '../ui/Button';
import { Icon } from '../ui/Icon';
import { PlainText } from '../ui/PlainText';
import { INITIAL_BAND, next, nextDeadline, parseBandEvent, visible, type BandItem, type BandKind, type BandModel, type BandState } from './fsm';
import { COMPACT, bandSize, elapsed, levelBars, type NotchSize } from './layout';
import './band.css';

/** Answer of `band_fit`. */
export interface BandFit {
  shown: boolean;
  notch: NotchSize | null;
  /** The notch's left edge inside the band while the band wraps it. */
  notchLeft: number | null;
}

const NO_FIT: BandFit = { shown: false, notch: null, notchLeft: null };

/** The notch the band lays itself out around: the screen's, unless the core had to move the band beside the orb. */
export const layoutNotch = (fit: BandFit): NotchSize | null => (fit.shown && fit.notchLeft === null ? null : fit.notch);

const t = fr.band;

const act = (kind: BandKind, action: string) => void invoke('band_action', { kind, action }).catch(() => undefined);

function Bars({ level }: { level: number }) {
  return (
    <span className="band-bars" aria-hidden="true">
      {levelBars(level).map((h, i) => (
        <span key={i} style={{ height: h }} />
      ))}
    </span>
  );
}

function Card({ eyebrow, title, sub, children }: { eyebrow: ReactNode; title: ReactNode; sub?: ReactNode; children?: ReactNode }) {
  return (
    <div className="band-card">
      <div className="band-card-text">
        <span className="band-eyebrow">{eyebrow}</span>
        <span className="band-title">{title}</span>
        {sub && <span className="band-sub">{sub}</span>}
      </div>
      {children && <div className="band-actions">{children}</div>}
    </div>
  );
}

function noticeText(item: BandItem): string {
  const { notice = 'unavailable', count = 1 } = item.data;
  return fmt(notice === 'filesReceived' && count > 1 ? t.notice.filesReceivedMany : t.notice[notice], { n: count });
}

interface ViewProps {
  state: BandState;
  model: BandModel;
  now: number;
  /** Where the notch sits inside the band (`null`: the band does not wrap one). */
  notch: (NotchSize & { left: number }) | null;
}

/** The band's drawing for one state; no window, no core (the gallery shows each state with it). */
export function BandView({ state, model, now, notch }: ViewProps) {
  if (state === 'hidden') return null;
  const item = model.items[state];
  if (!item) return null;
  const compact = COMPACT.includes(state);
  const style = notch ? ({ '--notch-left': `${notch.left}px`, '--notch-w': `${notch.width}px`, '--notch-h': `${notch.height}px` } as CSSProperties) : undefined;
  const label = state === 'notice' ? noticeText(item) : t.status[state];

  let body: ReactNode;
  switch (state) {
    case 'dictation':
    case 'meeting':
      body = (
        <>
          <span className="band-wing">
            {state === 'meeting' ? <span className="band-rec" aria-hidden="true" /> : <span className="band-seed" aria-hidden="true" />}
            <Bars level={model.level} />
          </span>
          {notch && <span className="band-housing" aria-hidden="true" />}
          <span className="band-wing band-wing-end">
            <span className="band-timer">{elapsed(item.since, now)}</span>
            {state === 'meeting' && (
              <button type="button" className="band-icon-btn" aria-label={t.meeting.stop} title={t.meeting.stop} onClick={() => act('meeting', 'stop')}>
                <span className="band-stop" aria-hidden="true" />
              </button>
            )}
          </span>
        </>
      );
      break;
    case 'drop':
      body = (
        <div className="band-drop">
          <Icon name="download" size={18} />
          <div className="band-card-text">
            <span className="band-title">{t.drop.title}</span>
            <span className="band-sub">{t.drop.sub}</span>
          </div>
        </div>
      );
      break;
    case 'call':
      body = (
        <Card
          eyebrow={item.data.app ? <PlainText value={fmt(t.call.via, { app: item.data.app })} max={60} /> : t.call.eyebrow}
          title={<PlainText value={item.data.caller ?? t.call.unknown} max={60} />}
        >
          <Button variant="secondary" size="small" onClick={() => act('call', 'decline')}>
            {t.call.decline}
          </Button>
          <Button variant="primary" size="small" onClick={() => act('call', 'answer')}>
            {t.call.answer}
          </Button>
        </Card>
      );
      break;
    case 'proposal':
      body = (
        <Card
          eyebrow={t.proposal.eyebrow}
          title={t.proposal.title}
          sub={item.data.app ? <PlainText value={fmt(t.proposal.sub, { app: item.data.app })} max={80} /> : undefined}
        >
          <Button variant="secondary" size="small" onClick={() => act('proposal', 'later')}>
            {t.later}
          </Button>
          <Button variant="primary" size="small" onClick={() => act('proposal', 'record')}>
            {t.proposal.record}
          </Button>
        </Card>
      );
      break;
    case 'update':
      body = (
        <Card
          eyebrow={t.update.eyebrow}
          title={item.data.version ? <PlainText value={fmt(t.update.title, { version: item.data.version })} max={60} /> : t.update.titleNoVersion}
          sub={t.update.sub}
        >
          <Button variant="secondary" size="small" onClick={() => act('update', 'later')}>
            {t.later}
          </Button>
          <Button variant="primary" size="small" onClick={() => act('update', 'install')}>
            {t.update.install}
          </Button>
        </Card>
      );
      break;
    default:
      body = <span className="band-notice">{label}</span>;
  }

  return (
    <div className="band" data-state={state} data-compact={compact ? '' : undefined} data-notch={notch ? '' : undefined} style={style}>
      <div className="band-shape" role={state === 'call' || state === 'proposal' ? 'alert' : 'status'} aria-label={label}>
        {notch && !compact && <span className="band-notch-row" aria-hidden="true" />}
        <div className="band-body">{body}</div>
      </div>
    </div>
  );
}

/**
 * The band window (`?view=band`): hears the core's `band-event`s, shows the most urgent live
 * activity and asks the core for its size; empty, it asks for nothing and the core hides it.
 */
export function Band() {
  const [model, setModel] = useState<BandModel>(INITIAL_BAND);
  const [now, setNow] = useState(() => Date.now());
  const [fit, setFit] = useState<BandFit>(NO_FIT);
  const seq = useRef(0);

  useEffect(() => {
    const off = getCurrentWebviewWindow().listen('band-event', (e) => {
      const ev = parseBandEvent(e.payload);
      if (!ev) return;
      const at = Date.now();
      setModel((m) => next(m, ev, at));
      setNow(at);
    });
    return () => void off.then((f) => f());
  }, []);

  // A notice (or any item with a deadline) folds on its own: one timeout to the next deadline.
  useEffect(() => {
    const due = nextDeadline(model);
    if (due === null) return;
    const id = window.setTimeout(() => {
      const at = Date.now();
      setModel((m) => next(m, { type: 'tick' }, at));
      setNow(at);
    }, Math.max(0, due - Date.now()) + 20);
    return () => window.clearTimeout(id);
  }, [model]);

  const state = visible(model, now);

  // The timer of a dictation or a meeting: one render per second, only while one shows.
  const since = state !== 'hidden' ? model.items[state]?.since : undefined;
  useEffect(() => {
    if (since === undefined || !COMPACT.includes(state)) return;
    const id = window.setTimeout(() => setNow(Date.now()), 1000 - ((Date.now() - since) % 1000) + 5);
    return () => window.clearTimeout(id);
  }, [state, since, now]);

  const notch = layoutNotch(fit);
  const { width, height } = bandSize(state, notch);
  useEffect(() => {
    const mine = ++seq.current;
    void invoke<BandFit>('band_fit', { width, height })
      .then((f) => {
        if (mine === seq.current && f) setFit(f);
      })
      .catch(() => undefined);
  }, [width, height]);

  const placed = notch && fit.notchLeft !== null ? { ...notch, left: fit.notchLeft } : null;
  return <BandView state={state} model={model} now={now} notch={placed} />;
}
