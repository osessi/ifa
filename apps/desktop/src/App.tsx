import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import type { BrainStatus } from '@ifa/protocol';
import fr from './i18n/fr.json';
import { Orb } from './orb/Orb';
import { orbStateFromAgent, type OrbState } from './orb/orbState';
import { ERROR_ORB_MS } from './agent/agentStore';
import { useAgentUi } from './agent/useAgentUi';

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

/**
 * Orb window: follows the brain status and the agent's turn, restores its saved position,
 * saves it after a drag; right click opens the settings.
 */
export function App() {
  const [ui, dispatch] = useAgentUi();
  const [state, setState] = useState<OrbState>('offline');
  const dragged = useRef(false);

  // Brain status + agent turn -> orb state.
  useEffect(() => setState((cur) => orbStateFromAgent(ui, cur)), [ui]);

  // A turn error shows on the orb for 4 s, then the orb goes back to sleep.
  useEffect(() => {
    if (ui.phase !== 'error') return;
    const timer = window.setTimeout(() => dispatch({ kind: 'ui:error_expired' }), ERROR_ORB_MS);
    return () => window.clearTimeout(timer);
  }, [ui.phase, ui.turnId, dispatch]);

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

  const onOpenSettings = useCallback(() => {
    void invoke('settings_open').catch(() => undefined);
  }, []);

  return (
    <Orb
      state={state}
      label={fr.orb.label[state]}
      hint={fr.orb.hint}
      onDragStart={onDragStart}
      onContextMenu={onOpenSettings}
    />
  );
}
