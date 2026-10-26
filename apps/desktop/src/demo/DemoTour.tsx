import { useEffect, useRef, useState } from 'react';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { BandView } from '../band/Band';
import { INITIAL_BAND, next as bandNext, type BandKind } from '../band/fsm';
import { bandSize } from '../band/layout';
import { DropLayer } from '../orb/DropLayer';
import { Orb, createOrbInput } from '../orb/Orb';
import { vitalsHint } from '../orb/orbState';
import { Badge } from '../ui/Badge';
import { Button } from '../ui/Button';
import { ZoneSelection } from '../zone/ZoneOverlay';
import { SCRIPT, type Beat } from './script';
import './demo.css';

const t = fr.demo;
const b = t.beats;
/** Words of the dictated sentence appear one after the other, as if spoken. */
const WORD_MS = 280;
const ORB_SIZE = 160;

/** The dictation step: the sentence typed word by word into a made-up field. */
function Dictated() {
  const words = b.dictation.text.split(' ');
  const [n, setN] = useState(0);
  useEffect(() => {
    if (n >= words.length) return;
    const id = window.setTimeout(() => setN(n + 1), WORD_MS);
    return () => window.clearTimeout(id);
  }, [n, words.length]);
  return (
    <label className="demo-field">
      <span>{b.dictation.field}</span>
      <textarea readOnly rows={3} value={words.slice(0, n).join(' ')} />
    </label>
  );
}

/** What a step shows beside Ifa's line (all invented, nothing read from the machine). */
function Scene({ beat }: { beat: Beat }) {
  switch (beat.id) {
    case 'ask':
      return <p className="demo-you">{`${t.you} · ${b.ask.you}`}</p>;
    case 'dictation':
      return <Dictated />;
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
    case 'zone':
      return (
        <>
          <div className="demo-screen">
            <p>{b.zone.screen}</p>
            <ZoneSelection box={{ x: 12, y: 18, w: 296, h: 54 }} width={320} height={140} />
          </div>
          <p className="demo-you">{`${t.you} · ${b.zone.you}`}</p>
          <p>{b.zone.answer}</p>
        </>
      );
    case 'vitals':
      return <p className="demo-you">{vitalsHint({ mood: 'hot', top: null, battery: null })}</p>;
    default:
      return null;
  }
}

/** The band card of a step, drawn as the band window would, never clickable (its buttons call the core). */
function DemoBand({ beat }: { beat: Beat }) {
  if (!beat.band || beat.band.type !== 'start') return null;
  const kind: BandKind = beat.band.kind;
  const model = bandNext(INITIAL_BAND, beat.band, Date.now());
  const { width, height } = bandSize(kind, null);
  return (
    <div className="demo-band" style={{ width, height }} inert>
      <BandView state={kind} model={model} now={Date.now()} notch={null} />
    </div>
  );
}

/**
 * The guided tour (`À propos` > « Lancer la démo »): scripted steps with invented data and Ifa's
 * prerecorded lines. It never calls the core: no model, no key, no tool, nothing written; leaving
 * it (« Quitter la démo » or Échap) unmounts it and nothing remains.
 */
export function DemoTour({ onExit }: { onExit: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const exit = useRef<HTMLButtonElement>(null);
  const input = useRef(createOrbInput()).current;
  const [i, setI] = useState(0);
  const [paused, setPaused] = useState(false);
  const beat = SCRIPT[i]!;
  const last = i === SCRIPT.length - 1;

  useEffect(() => {
    const d = dialog.current;
    if (d && !d.open) d.showModal();
    exit.current?.focus();
    return () => d?.close();
  }, []);

  useEffect(() => {
    input.drop = beat.drop ?? 'idle';
    input.dropAt = performance.now();
    input.cursor = beat.drop ? [0.7, 0.45] : null;
    input.wake();
    if (paused || last) return;
    const id = window.setTimeout(() => setI(i + 1), beat.ms);
    return () => window.clearTimeout(id);
  }, [i, paused, last, beat, input]);

  return (
    <dialog
      ref={dialog}
      className="demo-tour"
      aria-label={t.title}
      onCancel={(e) => {
        e.preventDefault();
        onExit();
      }}
    >
      <header className="demo-head">
        <Badge tone="accent">{t.badge}</Badge>
        <span className="demo-notice">{t.notice}</span>
        <Button variant="secondary" size="small" ref={exit} onClick={onExit}>
          {t.exit}
        </Button>
      </header>
      <div className="demo-stage">
        <div className="demo-orb orb-host">
          <Orb state={beat.orb} label={fr.orb.label[beat.orb]} input={input} mood={beat.mood} decorative />
          <DropLayer gift={beat.drop ? { icon: null, x: 150, y: 10, id: i } : null} chip={beat.drop ? b.drop.chip : null} size={ORB_SIZE} />
        </div>
        <DemoBand beat={beat} />
        <section className="demo-text" aria-live="polite">
          <h2>{beat.title}</h2>
          <p className="demo-say">{beat.say}</p>
          <Scene beat={beat} />
        </section>
      </div>
      <footer className="demo-foot">
        <span className="demo-step">{fmt(t.step, { n: i + 1, total: SCRIPT.length })}</span>
        <Button variant="plain" size="small" disabled={last} onClick={() => setPaused(!paused)}>
          {paused ? t.play : t.pause}
        </Button>
        <Button variant="secondary" size="small" disabled={i === 0} onClick={() => setI(i - 1)}>
          {t.back}
        </Button>
        <Button variant="primary" size="small" onClick={last ? onExit : () => setI(i + 1)}>
          {last ? t.exit : t.next}
        </Button>
      </footer>
    </dialog>
  );
}
