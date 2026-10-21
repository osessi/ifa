import { useEffect } from 'react';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import type { DailyEvent } from '@ifa/protocol';
import { parseDailyEvent } from './dailyStore';

/** `daily-event` relayed by the core to this window, checked before use. */
export function useDailyEvents(onEvent: (ev: DailyEvent) => void): void {
  useEffect(() => {
    const unlisten = getCurrentWebviewWindow().listen<unknown>('daily-event', (e) => {
      const ev = parseDailyEvent(e.payload);
      if (ev) onEvent(ev);
    });
    return () => void unlisten.then((f) => f());
  }, [onEvent]);
}
