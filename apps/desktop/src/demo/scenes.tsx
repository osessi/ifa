import { Suspense, lazy, useEffect, useMemo, useState } from 'react';
import fr from '../i18n/fr.json';
import { ConfirmBox } from '../agent/Bubble';
import { benchCore } from '../graph/bench/bench';
import { vitalsHint } from '../orb/orbState';
import { Icon } from '../ui/Icon';
import { ZoneSelection } from '../zone/ZoneOverlay';
import type { Beat } from './script';

const t = fr.demo;
const b = t.beats;
/** Words of the dictated sentence appear one after the other, as if spoken. */
const WORD_MS = 280;

// The real graph window, loaded only when its step shows (it brings the 3D renderer).
const GraphView = lazy(() => import('../graph/hud/GraphView').then((m) => ({ default: m.GraphView })));

/** A step's own little timeline: 0, 1, … `last`, one every `ms`; at once on `last` when motion is reduced. */
function useStep(last: number, ms: number, still: boolean): number {
  const [n, setN] = useState(0);
  useEffect(() => {
    if (still || n >= last) return;
    const id = window.setTimeout(() => setN(n + 1), ms);
    return () => window.clearTimeout(id);
  }, [n, last, ms, still]);
  return still ? last : n;
}

const You = ({ text }: { text: string }) => <p className="demo-you">{`${t.you} · ${text}`}</p>;

function Dictated({ still }: { still: boolean }) {
  const words = b.dictation.text.split(' ');
  const n = useStep(words.length, WORD_MS, still);
  return (
    <label className="demo-field">
      <span>{b.dictation.field}</span>
      <textarea readOnly rows={3} value={words.slice(0, n).join(' ')} />
    </label>
  );
}

function Notification({ still }: { still: boolean }) {
  const n = useStep(1, 4000, still);
  const m = b.notification;
  return (
    <>
      <div className="demo-card">
        <Icon name="bell" />
        <div>
          <strong>{`${m.from} · ${m.app}`}</strong>
          <p>{m.message}</p>
        </div>
      </div>
      {n >= 1 && (
        <>
          <You text={m.you} />
          <p>{m.reply}</p>
        </>
      )}
    </>
  );
}

/** A made-up web page Ifa works in, with the pointer moving from the field to the button to the results. */
function Web({ still }: { still: boolean }) {
  const n = useStep(5, 1300, still);
  const w = b.web;
  const at = ['start', 'field', 'field', 'button', 'button', 'result'][n];
  return (
    <>
      <You text={w.you} />
      <div className="demo-browser">
        <div className="demo-address">{w.address}</div>
        <div className="demo-page">
          <div className="demo-search">
            <span className="demo-input">{n >= 2 ? w.query : w.field}</span>
            <span className="demo-go" data-pressed={n === 4 || undefined}>
              {w.button}
            </span>
          </div>
          {n >= 4 && (
            <ul className="demo-results" aria-label={w.results}>
              <li>{w.result1}</li>
              <li>{w.result2}</li>
              <li>{w.result3}</li>
            </ul>
          )}
          <span className="demo-pointer" data-at={at}>
            <Icon name="pointer" size={18} />
          </span>
        </div>
      </div>
    </>
  );
}

function Video({ still }: { still: boolean }) {
  const n = useStep(4, 2200, still);
  const v = b.youtube;
  return (
    <>
      <You text={v.you} />
      <div className="demo-video">
        <Icon name="play" size={28} />
        <div>
          <strong>{v.video}</strong>
          <p>{v.channel}</p>
        </div>
      </div>
      {n >= 1 && n < 3 && (
        <div className="demo-note">
          <h4>{v.transcribing}</h4>
          <p>{v.line1}</p>
          {n >= 2 && <p>{v.line2}</p>}
        </div>
      )}
      {n >= 3 && (
        <div className="demo-note">
          <h4>{v.summaryLabel}</h4>
          <p>{v.summary}</p>
          {n >= 4 && (
            <>
              <h4>{v.usefulLabel}</h4>
              <p className="demo-you">{v.interests}</p>
              <ul>
                <li>{v.useful1}</li>
                <li>{v.useful2}</li>
              </ul>
            </>
          )}
        </div>
      )}
    </>
  );
}

const f = b.files;
/** The messy folder, then where each file goes. */
const FILES = [
  [f.f1, f.invoices],
  [f.f2, f.photos],
  [f.f3, f.quotes],
  [f.f4, f.contracts],
  [f.f5, f.photos],
  [f.f6, f.invoices],
] as const;

function Files({ still }: { still: boolean }) {
  const n = useStep(2, 3000, still);
  const folders = [...new Set(FILES.map(([, folder]) => folder))];
  return (
    <div className="demo-note">
      <h4>{n === 0 ? f.folder : `${f.folder} · ${f.tidy}`}</h4>
      {n === 0 ? (
        <ul className="demo-files">
          {FILES.map(([name]) => (
            <li key={name}>{name}</li>
          ))}
        </ul>
      ) : (
        folders.map((folder) => (
          <div key={folder}>
            <strong>{folder}</strong>
            <ul className="demo-files">
              {FILES.filter(([, at]) => at === folder).map(([name]) => (
                <li key={name} data-found={(n >= 2 && name === f.f4) || undefined}>
                  {name}
                </li>
              ))}
            </ul>
          </div>
        ))
      )}
      {n >= 2 && (
        <>
          <You text={f.you} />
          <p>{f.found}</p>
        </>
      )}
    </div>
  );
}

/** The graph window itself, over a synthetic memory (the bench's fake core: no brain, no lock, never the real core). */
function Memory() {
  const core = useMemo(() => benchCore({ entities: 30, episodes: 120, days: 45 }), []);
  return (
    <div className="demo-graph" inert>
      <Suspense fallback={null}>
        <GraphView invoke={core.invoke} listen={core.listen} />
      </Suspense>
    </div>
  );
}

function Legba() {
  // Ten minutes left on the card's clock, as the core would give.
  const [expiresAt] = useState(() => Date.now() + 10 * 60_000);
  return (
    <div className="demo-legba" inert>
      <ConfirmBox
        card={{ requestId: 'demo', tool: 'send_message', summary: b.legba.summary, risk: 'external', untrusted: false, expiresAt }}
        preview={null}
        inputBusy={false}
        onLost={() => undefined}
      />
    </div>
  );
}

/**
 * What a step shows beside Ifa's line: invented data in house components or light stand-ins, never the
 * machine's. Anything with buttons that would reach the core is inert.
 */
export function Scene({ beat, still }: { beat: Beat; still: boolean }) {
  switch (beat.id) {
    case 'ask':
      return <You text={b.ask.you} />;
    case 'notification':
      return <Notification still={still} />;
    case 'dictation':
      return <Dictated still={still} />;
    case 'meeting':
      return (
        <div className="demo-note">
          <h3>{b.meeting.name}</h3>
          <p>{b.meeting.summary}</p>
          <h4>{b.meeting.decisionsLabel}</h4>
          <p>{b.meeting.decision}</p>
          <h4>{b.meeting.tasksLabel}</h4>
          <ul>
            <li>{b.meeting.task1}</li>
            <li>{b.meeting.task2}</li>
          </ul>
        </div>
      );
    case 'web':
      return <Web still={still} />;
    case 'youtube':
      return <Video still={still} />;
    case 'files':
      return <Files still={still} />;
    case 'zone':
      return (
        <>
          <div className="demo-screen">
            <p>{b.zone.screen}</p>
            <ZoneSelection box={{ x: 12, y: 18, w: 296, h: 54 }} width={320} height={140} />
          </div>
          <You text={b.zone.you} />
          <p>{b.zone.answer}</p>
        </>
      );
    case 'memory':
      return <Memory />;
    case 'legba':
      return <Legba />;
    case 'vitals':
      return <p className="demo-you">{vitalsHint({ mood: 'hot', top: null, battery: null })}</p>;
    default:
      return null;
  }
}
