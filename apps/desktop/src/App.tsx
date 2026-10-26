import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { Menu } from '@tauri-apps/api/menu';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import type { BrainStatus, DndState, VoiceEvent } from '@ifa/protocol';
import fr from './i18n/fr.json';
import { Orb, createOrbInput } from './orb/Orb';
import { Crown, type CrownAction } from './orb/Crown';
import { DropLayer, useOrbDrop } from './orb/DropLayer';
import { CROSS_LAYOUT, createCrown, onShape, type CrownLayout } from './orb/crownLogic';
import { dndActive } from './daily/dailyStore';
import { fmt } from './i18n/format';
import { DEFAULT_EYES, ORB_EYES_KEY, ORB_REST_KEY, eyesPref, isClick, lookToward, orbTier, restPref, type EyeStyle, type OrbTier, type RestPref } from './orb/look';
import { onAppearance, useA11y } from './theme/theme';
import { CALM, orbStateFromAgent, parseVitals, vitalsHint, type OrbState } from './orb/orbState';
import { scheduleErrorExpiry } from './agent/agentStore';
import { useAgentUi } from './agent/useAgentUi';
import { INITIAL_VOICE_VIEW, createVoiceStore, notHeardText, orbStateWithVoice, type VoiceView } from './voice/voiceStore';

const POSITION_KEY = 'orb.position';
const SAVE_DEBOUNCE_MS = 300;
const NOTICE_MS = 4000;
/** Answer of `orb_watch`: what the orb needs to pace itself. */
interface OrbEnv {
  following: boolean;
  lowPower: boolean;
  appleSilicon: boolean;
}

interface SavedPosition {
  x: number;
  y: number;
}

const isI32 = (n: unknown): n is number =>
  Number.isInteger(n) && (n as number) >= -2147483648 && (n as number) <= 2147483647;

function isSavedPosition(v: unknown): v is SavedPosition {
  const p = v as SavedPosition | null;
  return !!p && isI32(p.x) && isI32(p.y);
}

/**
 * Orb window: follows the brain status and the agent's turn, restores its saved position,
 * saves it after a drag; right click opens its menu (settings, memory).
 */
export function App() {
  const [ui, dispatch] = useAgentUi();
  const [state, setState] = useState<OrbState>('offline');
  const [voice, setVoice] = useState<VoiceView>(INITIAL_VOICE_VIEW);
  const [badge, setBadge] = useState(0);
  const [dnd, setDnd] = useState<DndState | null>(null);
  const [dndOn, setDndOn] = useState(false);
  // The open crown's buttons, as the core laid them out (`null` while folded).
  const [layout, setLayout] = useState<CrownLayout | null>(null);
  const layoutRef = useRef<CrownLayout | null>(null);
  layoutRef.current = layout;
  // The crown was opened from the keyboard: its first button takes the focus, and the orb gets it back.
  const [crownByKey, setCrownByKey] = useState(false);
  // Read when the crown opens (no polling): its record button says « Arrêter » during a meeting.
  const [recording, setRecording] = useState(false);
  const orbButton = useRef<HTMLDivElement>(null);
  const crown = useRef<ReturnType<typeof createCrown> | null>(null);
  crown.current ??= createCrown((open) => {
    // The window grows around the orb's centre (the orb never moves), and shrinks back; opening
    // answers where the buttons fit (turned away from a screen edge).
    if (open) {
      void invoke<{ recording: boolean }>('meeting_status')
        .then((s) => setRecording(s.recording))
        .catch(() => setRecording(false));
      void invoke<CrownLayout | null>('orb_crown', { open })
        .then((l) => crown.current!.open && setLayout(l ?? CROSS_LAYOUT))
        .catch(() => crown.current!.open && setLayout(CROSS_LAYOUT));
      return;
    }
    // Folded with the focus inside it: back to the orb, never lost to the page.
    if (document.activeElement?.closest('.crown')) orbButton.current?.focus();
    setLayout(null);
    setCrownByKey(false);
    void invoke('orb_crown', { open }).catch(() => undefined);
  });
  const crownOpen = layout !== null;
  const dragged = useRef(false);
  const moved = useRef(false);
  const input = useRef(createOrbInput()).current;
  const { reduceMotion } = useA11y();
  // A file given to the orb: drop zone, gulp, chip.
  const drop = useOrbDrop(input);
  const [eyes, setEyes] = useState<EyeStyle>(DEFAULT_EYES);
  const [rest, setRest] = useState<RestPref>('breathe');
  const [env, setEnv] = useState<OrbEnv | null>(null);
  // A short notice on the orb (a refused memory unlock): error look and tooltip for a few seconds.
  const [notice, setNotice] = useState<string | null>(null);
  useEffect(() => {
    if (!notice) return;
    const id = window.setTimeout(() => setNotice(null), NOTICE_MS);
    return () => window.clearTimeout(id);
  }, [notice]);

  // Brain status + agent turn -> orb state.
  useEffect(() => setState((cur) => orbStateFromAgent(ui, cur)), [ui]);

  // A turn error shows on the orb for 4 s, then the orb goes back to sleep.
  useEffect(() => scheduleErrorExpiry(ui.phase, dispatch), [ui.phase, ui.turnId, dispatch]);

  // Voice events -> orb state and tooltip (the transcribed command goes to the agent bubble).
  useEffect(() => {
    const store = createVoiceStore();
    const unsubscribe = store.subscribe(setVoice);
    const unlisten = getCurrentWebviewWindow().listen<VoiceEvent>('voice-event', (e) => {
      if (e.payload.kind === 'level') {
        input.level = e.payload.level;
        input.levelAt = performance.now();
        input.wake();
      } else if (e.payload.kind === 'notHeard') {
        // Listened for a command and none came: the orb says why, briefly.
        setNotice(notHeardText(e.payload.reason));
      } else store.dispatch(e.payload);
    });
    return () => {
      unsubscribe();
      void unlisten.then((f) => f());
    };
  }, [input]);

  // The eyes follow the cursor anywhere on screen (core events, ≤ 30 per second while it moves)
  // and look toward Legba's card while it is shown.
  useEffect(() => {
    const win = getCurrentWebviewWindow();
    const cursor = win.listen<{ dx: number; dy: number }>('orb-cursor', (e) => {
      input.cursor = lookToward(e.payload.dx, e.payload.dy);
      input.wake();
    });
    const gaze = win.listen<{ x: number; y: number } | null>('orb-gaze', (e) => {
      input.gaze = e.payload ? [e.payload.x, e.payload.y] : null;
      input.wake();
    });
    // Low Power Mode switched while the orb is visible (the core notices it on the next move).
    const power = win.listen<OrbEnv>('orb-env', (e) => setEnv(e.payload));
    return () => {
      for (const u of [cursor, gaze, power]) void u.then((f) => f());
    };
  }, [input]);

  // Cursor following only while the orb is visible and motion is welcome; the answer also tells
  // the quality tier and the low-power mode (then the orb stays still at rest).
  useEffect(() => {
    const watch = () =>
      void invoke<OrbEnv>('orb_watch', { follow: !document.hidden && !reduceMotion })
        .then(setEnv)
        .catch(() => undefined);
    watch();
    document.addEventListener('visibilitychange', watch);
    return () => document.removeEventListener('visibilitychange', watch);
  }, [reduceMotion]);

  // Eye style and rest motion (Apparence settings), once the brain answers.
  useEffect(() => {
    const read = () => {
      void invoke<unknown>('settings_get', { key: ORB_EYES_KEY })
        .then((v) => setEyes(eyesPref(v)))
        .catch(() => undefined);
      void invoke<unknown>('settings_get', { key: ORB_REST_KEY })
        .then((v) => setRest(restPref(v)))
        .catch(() => undefined);
    };
    read();
    const unlisten = listen<BrainStatus>('brain-status', (e) => {
      if (e.payload.kind === 'ready') read();
    });
    // Changed in the settings: applied at once, no restart.
    const offLook = onAppearance((key, value) => {
      if (key === ORB_EYES_KEY) setEyes(eyesPref(value));
      if (key === ORB_REST_KEY) setRest(restPref(value));
    });
    return () => {
      offLook();
      void unlisten.then((f) => f());
    };
  }, []);

  // Badge: ringing reminders, re-read on each payload-free `daily-badge` signal (the orb sees nothing else of them).
  useEffect(() => {
    const read = () =>
      void invoke<number>('daily_badge')
        .then((n) => setBadge(Number.isInteger(n) && n > 0 ? n : 0))
        .catch(() => undefined);
    read();
    const offDaily = getCurrentWebviewWindow().listen('daily-badge', read);
    const offStatus = listen<BrainStatus>('brain-status', (e) => e.payload.kind === 'ready' && read());
    return () => {
      void offDaily.then((f) => f());
      void offStatus.then((f) => f());
    };
  }, []);

  // The machine's mood (sent on change, and again when the orb starts watching).
  const [vitals, setVitals] = useState(CALM);
  useEffect(() => {
    const off = getCurrentWebviewWindow().listen('orb-vitals', (e) => setVitals(parseVitals(e.payload)));
    return () => void off.then((f) => f());
  }, []);

  // Do-not-disturb state from the core (also sent again when the orb starts watching): the moon.
  useEffect(() => {
    const off = getCurrentWebviewWindow().listen<DndState | null>('orb-dnd', (e) => setDnd(e.payload ?? null));
    return () => void off.then((f) => f());
  }, []);
  useEffect(() => {
    const now = Date.now();
    setDndOn(dndActive(dnd, now));
    // A manual pause ends on its own: the moon goes at that time (no polling).
    if (!dnd?.until || dnd.auto || dnd.until <= now) return;
    const id = window.setTimeout(() => setDndOn(dndActive(dnd, Date.now())), Math.min(dnd.until - now + 50, 2 ** 31 - 1));
    return () => window.clearTimeout(id);
  }, [dnd]);

  // The menu bar icon shows the orb's state too (the core paces its changes).
  const shownState = notice ? 'error' : orbStateWithVoice(state, voice.orb);
  useEffect(() => {
    void invoke('orb_state_report', { state: shownState }).catch(() => undefined);
  }, [shownState]);

  // The crown follows the pointer over the orb window; Escape, a lost focus or a press off the orb
  // and its buttons fold it. Off that live shape, clicks go through the window to the apps behind:
  // the page says so once, the core lets them through and watches for the pointer's return.
  useEffect(() => {
    const c = crown.current!;
    const at = (e: PointerEvent): [number, number] => [e.clientX - window.innerWidth / 2, e.clientY - window.innerHeight / 2];
    const onMove = (e: PointerEvent) => {
      const [dx, dy] = at(e);
      c.move(dx, dy, e.buttons);
      if (e.buttons === 0 && !onShape(dx, dy, layoutRef.current)) void invoke('orb_hit', { inside: false }).catch(() => undefined);
    };
    const onDown = (e: PointerEvent) => {
      const [dx, dy] = at(e);
      if (!onShape(dx, dy, layoutRef.current)) c.fold();
    };
    const onLeave = () => c.leave();
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || !c.open) return;
      c.fold();
      orbButton.current?.focus();
    };
    const onFold = () => c.fold();
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerdown', onDown);
    window.addEventListener('pointercancel', onFold);
    document.documentElement.addEventListener('pointerleave', onLeave);
    window.addEventListener('keydown', onKey);
    window.addEventListener('blur', onFold);
    const win = getCurrentWebviewWindow();
    // While clicks go through: where the pointer is (far: the crown folds; a press elsewhere folds it).
    const offPointer = win.listen<{ dx: number; dy: number; down: boolean }>('orb-pointer', (e) => {
      c.move(e.payload.dx, e.payload.dy);
      if (e.payload.down) c.fold();
    });
    // A bubble, alerts or the panel are about to show beside the orb.
    const offFold = win.listen('orb-fold', onFold);
    return () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerdown', onDown);
      window.removeEventListener('pointercancel', onFold);
      document.documentElement.removeEventListener('pointerleave', onLeave);
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('blur', onFold);
      void offPointer.then((f) => f());
      void offFold.then((f) => f());
      c.dispose();
    };
  }, []);

  // Restore the saved position. Until the brain answers, the orb shows at the default spot.
  useEffect(() => {
    let active = true;
    let shown = false;
    const place = async () => {
      let saved: SavedPosition | null = null;
      let brainAnswered = false;
      try {
        const v = await invoke<unknown>('settings_get', { key: POSITION_KEY });
        brainAnswered = true;
        if (isSavedPosition(v)) saved = v;
      } catch {
        // Brain not ready yet: fall through to the default position.
      }
      if (!active || dragged.current) return;
      if (!shown || saved) {
        shown = true;
        try {
          await invoke('orb_place', { position: saved ? [saved.x, saved.y] : null });
        } catch {
          // Bad saved position or placement failure: fall back to the default spot.
          await invoke('orb_place', { position: null }).catch(() => undefined);
        }
      }
      return brainAnswered;
    };
    void place();
    const unlisten = listen<BrainStatus>('brain-status', (e) => {
      if (e.payload.kind === 'ready') void place();
    });
    return () => {
      active = false;
      void unlisten.then((f) => f());
    };
  }, []);

  // Save the position once a drag settles.
  useEffect(() => {
    let timer: number | undefined;
    const win = getCurrentWindow();
    const unlisten = win.onMoved(() => {
      moved.current = true;
      if (!dragged.current) return;
      window.clearTimeout(timer);
      timer = window.setTimeout(async () => {
        try {
          // Lue par le cœur : la fenêtre n'a pas le droit de lire sa géométrie elle-même.
          const [x, y] = await invoke<[number, number]>('orb_position');
          await invoke('settings_set', { key: POSITION_KEY, value: { x, y } });
        } catch {
          // Brain unavailable: the position is simply not saved this time.
        }
      }, SAVE_DEBOUNCE_MS);
    });
    return () => {
      window.clearTimeout(timer);
      void unlisten.then((f) => f());
    };
  }, []);

  const onDragStart = useCallback(() => {
    dragged.current = true;
    moved.current = false;
    const down = performance.now();
    crown.current!.press();
    void getCurrentWindow().startDragging();
    // Released quickly without moving the window: a click, the orb is happy and its crown opens
    // (or folds); a drag folds it.
    window.addEventListener(
      'mouseup',
      () => {
        const click = isClick(down, performance.now(), moved.current);
        crown.current!.release(!click);
        if (!click) return;
        input.happyAt = performance.now();
        input.wake();
      },
      { once: true },
    );
  }, [input]);

  const onOpenPanel = useCallback(() => {
    void invoke('panel_toggle').catch(() => undefined);
  }, []);
  const openGraph = useCallback(
    () =>
      void invoke<{ opened: boolean; reason: string | null }>('graph_open')
        .then((r) => {
          if (!r.opened && r.reason !== 'unavailable') setNotice(fr.orb.memoryRefused);
        })
        .catch(() => undefined),
    [],
  );
  const onCrown = useCallback(
    (a: CrownAction) => {
      // The focus goes back to the orb (a keyboard owner keeps their place).
      orbButton.current?.focus();
      crown.current!.fold();
      if (a === 'talk') void invoke('orb_listen').catch(() => undefined);
      else if (a === 'today') void invoke('panel_toggle', { show: true }).catch(() => undefined);
      else if (a === 'memory') openGraph();
      // The owner's click: the core may then show the system-audio prompt.
      else if (a === 'record') void invoke(recording ? 'meeting_stop' : 'meeting_start').catch(() => undefined);
      else void invoke('settings_open').catch(() => undefined);
    },
    [openGraph, recording],
  );

  // Right click: native menu « panneau du quotidien » / « Réglages… » / « Liste des souvenirs… » / « Ma mémoire » (built once).
  const menu = useRef<Promise<Menu> | null>(null);
  const onOpenMenu = useCallback(() => {
    menu.current ??= Menu.new({
      items: [
        { id: 'panel', text: fr.daily.panel.open, action: onOpenPanel },
        { id: 'settings', text: fr.orb.menu.settings, action: () => void invoke('settings_open').catch(() => undefined) },
        {
          id: 'memory',
          text: fr.orb.menu.memory,
          action: () =>
            void invoke('memory_open').catch((e) => {
              if (e === 'refused') setNotice(fr.orb.memoryRefused);
            }),
        },
        { id: 'graph', text: fr.orb.menu.graph, action: openGraph },
      ],
    });
    void menu.current.then((m) => m.popup()).catch(() => {
      menu.current = null;
      void invoke('settings_open').catch(() => undefined);
    });
  }, [onOpenPanel, openGraph]);

  const tier: OrbTier = orbTier(env?.appleSilicon ?? false);
  const label = [notice ?? voice.tooltip ?? fr.orb.label[shownState], dndOn ? fr.orb.dnd : null, badge > 0 ? fmt(fr.orb.ringing, { n: badge }) : null, vitalsHint(vitals)]
    .filter(Boolean)
    .join(' · ');
  return (
    <div className="orb-host">
      <div
        ref={orbButton}
        className="orb-host-orb"
        role="button"
        tabIndex={0}
        aria-label={`${fr.orb.button}. ${label}`}
        aria-expanded={crownOpen}
        aria-controls={crownOpen ? 'orb-crown' : undefined}
        onKeyDown={(e) => {
          if (e.key !== 'Enter' && e.key !== ' ') return;
          e.preventDefault();
          setCrownByKey(!crown.current!.open);
          crown.current!.activate();
        }}
      >
        <Orb
          state={shownState}
          label={label}
          hint={fr.orb.hint}
          onDragStart={onDragStart}
          onContextMenu={() => {
            crown.current!.fold();
            onOpenMenu();
          }}
          input={input}
          eyes={eyes}
          rest={env?.lowPower ? 'still' : rest}
          tier={tier}
          badge={badge}
          dnd={dndOn}
          mood={vitals.mood}
          dropZone={drop.zone}
        />
      </div>
      <DropLayer gift={drop.gift} chip={drop.chip} />
      {layout && <Crown id="orb-crown" layout={layout} onAction={onCrown} badge={badge} recording={recording} autoFocus={crownByKey} />}
    </div>
  );
}
