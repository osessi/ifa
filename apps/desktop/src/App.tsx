import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import type { BrainStatus, VoiceEvent } from '@ifa/protocol';
import fr from './i18n/fr.json';
import { Orb } from './orb/Orb';
import { createStatusSync } from './orb/statusSync';
import { orbStateFromBrain, type OrbState } from './orb/orbState';
import { Bubble } from './voice/Bubble';
import { createVoiceStore, orbStateWithVoice, type VoiceView } from './voice/voiceStore';

const POSITION_KEY = 'orb.position';
const SAVE_DEBOUNCE_MS = 300;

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

/** Orb window: tracks the brain status, restores its saved position, saves it after a drag. */
export function App() {
  const [state, setState] = useState<OrbState>('offline');
  const [voice, setVoice] = useState<VoiceView>({ orb: null, bubble: null, tooltip: null });
  const dragged = useRef(false);

  // Voice events -> orb state, transcription bubble and tooltip.
  useEffect(() => {
    const store = createVoiceStore();
    const unsubscribe = store.subscribe(setVoice);
    // Scoped to the orb window: the core sends the transcribed command to it alone.
    const unlisten = getCurrentWebviewWindow().listen<VoiceEvent>('voice-event', (e) => store.dispatch(e.payload));
    const timer = window.setInterval(() => store.expire(), 250);
    return () => {
      unsubscribe();
      window.clearInterval(timer);
      void unlisten.then((f) => f());
    };
  }, []);

  // Brain status -> orb state.
  useEffect(() => {
    let active = true;
    const sync = createStatusSync((s) => setState((cur) => orbStateFromBrain(s, cur)));
    const unlisten = listen<BrainStatus>('brain-status', (e) => sync.onEvent(e.payload));
    // The core may have emitted statuses before this window started listening; a poll reply
    // arriving after a live event is stale and ignored.
    void invoke<BrainStatus>('brain_status').then((s) => active && sync.onPoll(s));
    return () => {
      active = false;
      void unlisten.then((f) => f());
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
          const scale = await win.scaleFactor();
          const pos = (await win.outerPosition()).toLogical(scale);
          await invoke('settings_set', {
            key: POSITION_KEY,
            value: { x: Math.round(pos.x), y: Math.round(pos.y) },
          });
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

  const shown = orbStateWithVoice(state, voice.orb);
  return (
    <div
      className="orb-window"
      onContextMenu={(e) => {
        e.preventDefault();
        void invoke('voice_open_settings');
      }}
    >
      <Orb state={shown} label={voice.tooltip ?? fr.orb.label[shown]} onDragStart={onDragStart} />
      {voice.bubble && <Bubble text={voice.bubble.text} />}
    </div>
  );
}
