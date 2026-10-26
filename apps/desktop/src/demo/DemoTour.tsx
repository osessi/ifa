import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { BandView } from '../band/Band';
import { INITIAL_BAND, next as bandNext, type BandKind } from '../band/fsm';
import { bandSize } from '../band/layout';
import { DropLayer } from '../orb/DropLayer';
import { Orb, createOrbInput } from '../orb/Orb';
import { Badge } from '../ui/Badge';
import { Button } from '../ui/Button';
import { useA11y } from '../theme/theme';
import { Scene } from './scenes';
import { SCRIPT, type Beat } from './script';
import './demo.css';

const t = fr.demo;
const b = t.beats;
const ORB_SIZE = 160;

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
 * it (« Quitter la démo » or Échap) unmounts it and nothing remains. With reduced motion nothing
 * moves on its own: the owner steps with the buttons or the arrow keys.
 */
export function DemoTour({ onExit }: { onExit: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const exit = useRef<HTMLButtonElement>(null);
  const input = useRef(createOrbInput()).current;
  const [i, setI] = useState(0);
  const [paused, setPaused] = useState(false);
  const still = useA11y().reduceMotion;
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
    if (paused || still || last) return;
    const id = window.setTimeout(() => setI(i + 1), beat.ms);
    return () => window.clearTimeout(id);
  }, [i, paused, still, last, beat, input]);

  const go = (to: number) => setI(Math.max(0, Math.min(SCRIPT.length - 1, to)));
  const onKey = (e: KeyboardEvent) => {
    if (e.target instanceof HTMLTextAreaElement) return;
    if (e.key === 'ArrowRight') go(i + 1);
    else if (e.key === 'ArrowLeft') go(i - 1);
    else return;
    e.preventDefault();
  };

  return (
    <dialog
      ref={dialog}
      className="demo-tour"
      aria-label={t.title}
      onKeyDown={onKey}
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
        <section className="demo-text">
          <div aria-live="polite">
            <h2>{beat.title}</h2>
            <p className="demo-say">{beat.say}</p>
          </div>
          <Scene key={beat.id} beat={beat} still={still} />
        </section>
      </div>
      <footer className="demo-foot">
        <span className="demo-step">{fmt(t.step, { n: i + 1, total: SCRIPT.length })}</span>
        {still ? (
          <span className="demo-step">{t.manual}</span>
        ) : (
          <Button variant="plain" size="small" disabled={last} onClick={() => setPaused(!paused)}>
            {paused ? t.play : t.pause}
          </Button>
        )}
        <Button variant="secondary" size="small" disabled={i === 0} onClick={() => go(i - 1)}>
          {t.back}
        </Button>
        <Button variant="primary" size="small" onClick={last ? onExit : () => go(i + 1)}>
          {last ? t.exit : t.next}
        </Button>
      </footer>
    </dialog>
  );
}
