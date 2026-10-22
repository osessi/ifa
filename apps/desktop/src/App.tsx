import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { Menu } from '@tauri-apps/api/menu';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import type { BrainStatus, VoiceEvent } from '@ifa/protocol';
import fr from './i18n/fr.json';
import { Orb } from './orb/Orb';
import { orbStateFromAgent, type OrbState } from './orb/orbState';
import { scheduleErrorExpiry } from './agent/agentStore';
import { useAgentUi } from './agent/useAgentUi';
import { INITIAL_VOICE_VIEW, createVoiceStore, orbStateWithVoice, type VoiceView } from './voice/voiceStore';

const POSITION_KEY = 'orb.position';
const SAVE_DEBOUNCE_MS = 300;
const NOTICE_MS = 4000;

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
  const dragged = useRef(false);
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
    const unlisten = getCurrentWebviewWindow().listen<VoiceEvent>('voice-event', (e) => store.dispatch(e.payload));
    return () => {
      unsubscribe();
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
    void getCurrentWindow().startDragging();
  }, []);

  const onOpenPanel = useCallback(() => {
    void invoke('panel_toggle').catch(() => undefined);
  }, []);

  // Right click: native menu « Réglages… » / « Ma mémoire… » / « Ma mémoire en 3D » (built once).
  const menu = useRef<Promise<Menu> | null>(null);
  const onOpenMenu = useCallback(() => {
    menu.current ??= Menu.new({
      items: [
        { id: 'settings', text: fr.orb.menu.settings, action: () => void invoke('settings_open').catch(() => undefined) },
        {
          id: 'memory',
          text: fr.orb.menu.memory,
          action: () =>
            void invoke('memory_open').catch((e) => {
              if (e === 'refused') setNotice(fr.orb.memoryRefused);
            }),
        },
        {
          id: 'graph',
          text: fr.orb.menu.graph,
          action: () =>
            void invoke<{ opened: boolean; reason: string | null }>('graph_open')
              .then((r) => {
                if (!r.opened && r.reason !== 'unavailable') setNotice(fr.orb.memoryRefused);
              })
              .catch(() => undefined),
        },
      ],
    });
    void menu.current.then((m) => m.popup()).catch(() => {
      menu.current = null;
      void invoke('settings_open').catch(() => undefined);
    });
  }, []);

  const shown = notice ? 'error' : orbStateWithVoice(state, voice.orb);
  return (
    <Orb
      state={shown}
      label={notice ?? voice.tooltip ?? fr.orb.label[shown]}
      hint={fr.orb.hint}
      onDragStart={onDragStart}
      onContextMenu={onOpenMenu}
      panelLabel={fr.daily.panel.open}
      onOpenPanel={onOpenPanel}
      badge={badge}
    />
  );
}
