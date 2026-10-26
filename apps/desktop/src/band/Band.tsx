import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import ifaIcon from '../../src-tauri/icons/128x128.png';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { Button } from '../ui/Button';
import { Icon, type IconName } from '../ui/Icon';
import { PlainText } from '../ui/PlainText';
import { INITIAL_BAND, PREVIEW_MAX, dictationSays, next, nextDeadline, parseBandEvent, visible, type BandItem, type BandKind, type BandModel, type BandState } from './fsm';
import { COMPACT, bandSize, elapsed, initials, levelBars, type NotchSize } from './layout';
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

const act = (kind: BandKind, action: string, id?: number) =>
  void invoke('band_action', id === undefined ? { kind, action } : { kind, action, id }).catch(() => undefined);

function Bars({ level }: { level: number }) {
  return (
    <span className="band-bars" aria-hidden="true">
      {levelBars(level).map((h, i) => (
        <span key={i} style={{ height: h }} />
      ))}
    </span>
  );
}

/**
 * The app's own icon as the system shows it (the core reads it; nothing is bundled), else a tile
 * with its initial. `size` in px.
 */
function AppIcon({ icon, app, size }: { icon?: string; app?: string; size: number }) {
  const style = { width: size, height: size } as CSSProperties;
  if (icon) return <img className="band-app-icon" src={icon} style={style} alt="" draggable={false} />;
  return (
    <span className="band-app-tile" style={style} aria-hidden="true">
      {initials(app ?? '').slice(0, 1)}
    </span>
  );
}

function Card({ lead, eyebrow, title, sub, children }: { lead: ReactNode; eyebrow: ReactNode; title: ReactNode; sub?: ReactNode; children?: ReactNode }) {
  return (
    <div className="band-card">
      {lead}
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

const NOTICE_GLYPH: Record<string, IconName> = { filesReceived: 'check', unavailable: 'cloud', meetingReady: 'check', meetingMic: 'mic' };

interface ViewProps {
  state: BandState;
  model: BandModel;
  now: number;
  /** Where the notch sits inside the band (`null`: the band does not wrap one). */
  notch: (NotchSize & { left: number }) | null;
  /** A dragged file is over the band. */
  hover?: boolean;
}

/** The band's drawing for one state; no window, no core (the gallery shows each state with it). */
export function BandView({ state, model, now, notch, hover = false }: ViewProps) {
  if (state === 'hidden') return null;
  const item = model.items[state];
  if (!item) return null;
  const { caller, app, icon, version, callId } = item.data;
  const says = state === 'dictation' && dictationSays(item);
  const compact = COMPACT.includes(state) && !says;
  const style = notch ? ({ '--notch-left': `${notch.left}px`, '--notch-w': `${notch.width}px`, '--notch-h': `${notch.height}px` } as CSSProperties) : undefined;
  const label = state === 'notice' ? noticeText(item) : says ? t.dictation[item.data.reason ?? 'failed'] : t.status[state];

  let body: ReactNode;
  switch (says ? 'saying' : state) {
    case 'saying':
      body = (
        <span className="band-notice">
          <Icon name="info" size={15} />
          <span className="band-notice-text">{label}</span>
          {item.data.phase === 'copied' && (
            <Button variant="secondary" size="small" onClick={() => act('dictation', 'copy')}>
              {t.dictation.copy}
            </Button>
          )}
        </span>
      );
      break;
    case 'dictation':
    case 'meeting':
      body = (
        <>
          <span className="band-wing">
            {state === 'meeting' ? (
              <>
                {(icon || app) && <AppIcon icon={icon} app={app} size={18} />}
                <span className="band-rec" aria-hidden="true" />
              </>
            ) : (
              <span className="band-seed" aria-hidden="true" />
            )}
            <Bars level={model.level} />
          </span>
          {notch && <span className="band-housing" aria-hidden="true" />}
          <span className="band-wing band-wing-end">
            {state === 'meeting' && item.data.micOnly && (
              <span className="band-mic-only" title={t.meeting.micOnly}>
                <Icon name="mic" size={13} label={t.meeting.micOnly} />
              </span>
            )}
            {state === 'dictation' && item.data.preview && item.data.phase !== 'transcribing' ? (
              <span className="band-preview">
                <PlainText value={item.data.preview} max={PREVIEW_MAX} />
              </span>
            ) : (
              <span className="band-timer">{item.data.phase === 'transcribing' ? t.dictation.transcribing : elapsed(item.since, now)}</span>
            )}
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
          <span className="band-seed band-seed-large" aria-hidden="true" />
          <span className="band-title">{hover ? t.drop.hover : t.drop.title}</span>
        </div>
      );
      break;
    case 'call': {
      const who = caller ? initials(caller) : '';
      body = (
        <div className="band-call">
          <span className="band-avatar" data-app={who ? undefined : ''} aria-hidden="true">
            {who ? <span className="band-initials">{who}</span> : <AppIcon icon={icon} app={app} size={40} />}
            {who && (icon || app) && (
              <span className="band-avatar-badge">
                <AppIcon icon={icon} app={app} size={18} />
              </span>
            )}
          </span>
          <div className="band-card-text">
            <span className="band-eyebrow">{app ? <PlainText value={fmt(t.call.via, { app })} max={60} /> : t.call.eyebrow}</span>
            <span className="band-title">
              <PlainText value={caller ?? t.call.unknown} max={60} />
            </span>
          </div>
          <div className="band-actions">
            <button type="button" className="band-round" data-tone="decline" aria-label={t.call.decline} title={t.call.decline} onClick={() => act('call', 'decline', callId)}>
              <Icon name="phone-off" size={18} />
            </button>
            <button type="button" className="band-round" data-tone="accept" aria-label={t.call.answer} title={t.call.answer} onClick={() => act('call', 'answer', callId)}>
              <Icon name="phone" size={18} />
            </button>
          </div>
        </div>
      );
      break;
    }
    case 'proposal':
      body = (
        <Card
          lead={<AppIcon icon={icon} app={app} size={36} />}
          eyebrow={app ? <PlainText value={fmt(t.proposal.sub, { app })} max={60} /> : t.proposal.eyebrow}
          title={t.proposal.title}
        >
          <Button variant="secondary" size="small" onClick={() => act('proposal', 'later')}>
            {t.later}
          </Button>
          <Button variant="primary" size="small" onClick={() => act('proposal', 'record')}>
            <span className="band-rec" aria-hidden="true" />
            {t.proposal.record}
          </Button>
        </Card>
      );
      break;
    case 'update':
      body = (
        <Card
          lead={<img className="band-app-icon" src={ifaIcon} width={36} height={36} alt="" draggable={false} />}
          eyebrow={t.update.eyebrow}
          title={version ? <PlainText value={fmt(t.update.title, { version })} max={60} /> : t.update.titleNoVersion}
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
      body = (
        <span className="band-notice" data-tone={item.data.notice === 'filesReceived' || item.data.notice === 'meetingReady' ? 'ok' : undefined}>
          <Icon name={NOTICE_GLYPH[item.data.notice ?? ''] ?? 'info'} size={15} />
          <span className="band-notice-text">{label}</span>
        </span>
      );
  }

  return (
    <div
      className="band"
      data-state={state}
      data-compact={compact ? '' : undefined}
      data-notch={notch ? '' : undefined}
      data-hover={hover ? '' : undefined}
      style={style}
    >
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
  const [hover, setHover] = useState(false);
  const seq = useRef(0);

  useEffect(() => {
    const win = getCurrentWebviewWindow();
    const off = win.listen('band-event', (e) => {
      const ev = parseBandEvent(e.payload);
      if (!ev) return;
      const at = Date.now();
      setModel((m) => next(m, ev, at));
      setNow(at);
    });
    // A file dragged over the band itself (the core's window events).
    const offZone = win.listen<{ phase?: unknown }>('drop-zone', (e) => setHover(e.payload?.phase === 'hover'));
    return () => {
      void off.then((f) => f());
      void offZone.then((f) => f());
    };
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
  // A dictation with something to say is laid out as a notice.
  const { width, height } = bandSize(state === 'dictation' && dictationSays(model.items.dictation) ? 'notice' : state, notch);
  // A call card names its call: the core counts it as shown only once it is placed on screen.
  const callId = state === 'call' ? model.items.call?.data.callId : undefined;
  useEffect(() => {
    const mine = ++seq.current;
    void invoke<BandFit>('band_fit', { width, height, callId })
      .then((f) => {
        if (mine === seq.current && f) setFit(f);
      })
      .catch(() => undefined);
  }, [width, height, callId]);

  const placed = notch && fit.notchLeft !== null ? { ...notch, left: fit.notchLeft } : null;
  return <BandView state={state} model={model} now={now} notch={placed} hover={hover && state === 'drop'} />;
}
