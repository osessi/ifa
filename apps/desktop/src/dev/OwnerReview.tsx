import { useEffect, useRef, useState, type PointerEvent } from 'react';
import type { DndState } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { DndControl } from '../daily/Panel';
import { Crown } from '../orb/Crown';
import { CROSS_LAYOUT, createCrown } from '../orb/crownLogic';
import { Orb } from '../orb/Orb';
import { StatePreview } from '../orb/StatePreview';
import type { EyeStyle, RestPref } from '../orb/look';
import { Button } from '../ui/Button';
import { SaveToast, notifySave } from '../ui/SaveToast';
import { Segmented } from '../ui/Segmented';
import restIcon from '../../src-tauri/icons/tray/rest.png?url';
import listenIcon from '../../src-tauri/icons/tray/listen.png?url';
import speakIcon from '../../src-tauri/icons/tray/speak.png?url';
import thinkIcon from '../../src-tauri/icons/tray/think.png?url';
import actIcon from '../../src-tauri/icons/tray/act.png?url';

// Dev-only captions (the gallery is never shipped; the real texts come from fr.json).
const L = {
  crown: 'Couronne de l’orbe',
  crownHint: 'Survolez l’orbe (pas seulement à côté) ou cliquez dessus. Échap replie.',
  saved: 'Enregistré',
  tray: 'Barre des menus',
  menu: 'Menu',
  ptt: '⌥⇧Espace',
};

const TRAY = [
  ['rest', restIcon],
  ['listen', listenIcon],
  ['speak', speakIcon],
  ['think', thinkIcon],
  ['act', actIcon],
] as const;

/**
 * The pieces of the owner's visual feedback, live: the orb window with its crown (hover or click,
 * as on the desktop), the save toast, the sensitive-source control, the do-not-disturb pills, the
 * menu bar icons and menu, and the state preview.
 */
export function OwnerReview({ eyes, rest }: { eyes: EyeStyle; rest: RestPref }) {
  return (
    <div className="owner-review">
      <section className="gallery-section">
        <h2>{L.crown}</h2>
        <p className="hint">{L.crownHint}</p>
        <CrownDemo eyes={eyes} rest={rest} />
      </section>
      <section className="gallery-section">
        <h2>{L.saved}</h2>
        <div className="gallery-row">
          <Button variant="primary" onClick={() => notifySave('saved')}>
            {fr.prefs.save}
          </Button>
          <Button variant="secondary" onClick={() => notifySave('failed')}>
            {fr.prefs.saveFailed}
          </Button>
        </div>
        <SaveToast />
      </section>
      <section className="gallery-section">
        <h2>{fr.prefs.sensitive.title}</h2>
        <SourcesDemo />
      </section>
      <section className="gallery-section">
        <h2>{fr.daily.dnd.label}</h2>
        <DndDemo />
      </section>
      <section className="gallery-section">
        <h2>{L.tray}</h2>
        <TrayDemo />
      </section>
      <section className="gallery-section">
        <h2>{fr.settings.general.states}</h2>
        <StatePreview eyes={eyes} rest={rest} />
      </section>
    </div>
  );
}

/** The orb window at its folded size, growing like the real one when the crown opens. */
function CrownDemo({ eyes, rest }: { eyes: EyeStyle; rest: RestPref }) {
  const [open, setOpen] = useState(false);
  const crown = useRef<ReturnType<typeof createCrown> | null>(null);
  crown.current ??= createCrown(setOpen);
  useEffect(() => {
    const c = crown.current!;
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && c.fold();
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
      c.dispose();
    };
  }, []);
  const onMove = (e: PointerEvent<HTMLDivElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    crown.current!.move(e.clientX - (r.left + r.width / 2), e.clientY - (r.top + r.height / 2));
  };
  return (
    <div className="crown-demo-desk">
      <div className="crown-demo-window" data-open={open} onPointerMove={onMove} onPointerLeave={() => crown.current!.leave()}>
        <div className="orb-host">
          <div
            className="orb-host-orb"
            onMouseDown={() => crown.current!.press()}
            onMouseUp={() => crown.current!.release(false)}
          >
            <Orb state="sleeping" label={fr.orb.label.sleeping} eyes={eyes} rest={rest} dnd badge={2} />
          </div>
          {open && <Crown id="gallery-crown" layout={CROSS_LAYOUT} onAction={() => crown.current!.fold()} badge={2} />}
        </div>
      </div>
    </div>
  );
}

function SourcesDemo() {
  const [rows, setRows] = useState<Record<string, 'online' | 'local' | 'refuse'>>({ Gmail: 'online', WhatsApp: 'local', Messages: 'refuse' });
  const t = fr.prefs.sensitive.policies;
  return (
    <div className="owner-sources">
      {Object.entries(rows).map(([name, policy]) => (
        <div key={name} className="role-row source-row">
          <span className="role-label">{name}</span>
          <Segmented
            size="large"
            label={name}
            value={policy}
            onChange={(p) => setRows((r) => ({ ...r, [name]: p }))}
            options={[
              { value: 'online', label: t.online, icon: 'cloud', tone: 'online' },
              { value: 'local', label: t.local, icon: 'laptop', tone: 'local' },
              { value: 'refuse', label: t.refuse, icon: 'ban', tone: 'refuse' },
            ]}
          />
        </div>
      ))}
    </div>
  );
}

function DndDemo() {
  const [dnd, setDnd] = useState<DndState>({ until: null, auto: null });
  return (
    <div className="owner-dnd">
      <DndControl dnd={dnd} onSet={(until) => setDnd({ until, auto: null })} />
    </div>
  );
}

/** The menu bar icons per state and the menu as macOS draws it (a picture: the real one is native). */
function TrayDemo() {
  const t = fr.tray;
  const d = fr.daily.dnd.choices;
  return (
    <div className="gallery-row">
      {TRAY.map(([state, src]) => (
        <figure key={state} className="tray-demo-icon">
          <span className="tray-demo-bar">
            <img src={src} width={18} height={18} alt={state} />
          </span>
          <figcaption>{state}</figcaption>
        </figure>
      ))}
      <ul className="tray-demo-menu" aria-label={L.menu}>
        <li>
          {t.talk} <kbd>{L.ptt}</kbd>
        </li>
        <li>{t.today}</li>
        <li>{t.graph}</li>
        <li role="separator" />
        <li>
          {fr.daily.dnd.label} › {d.off} · {d.hour} · {d.evening} · {d.tomorrow}
        </li>
        <li>{t.hideOrb}</li>
        <li role="separator" />
        <li>
          {t.settings} <kbd>⌘,</kbd>
        </li>
        <li>
          {t.quit} <kbd>⌘Q</kbd>
        </li>
      </ul>
    </div>
  );
}
