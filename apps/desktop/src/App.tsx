import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type { BrainStatus } from '@ifa/protocol';

/** Placeholder window until the orb (Task 7): shows the brain status code only. */
export function App() {
  const [status, setStatus] = useState<BrainStatus | null>(null);

  useEffect(() => {
    let active = true;
    const unlisten = listen<BrainStatus>('brain-status', (e) => setStatus(e.payload));
    // The core may have emitted statuses before this window started listening.
    invoke<BrainStatus>('brain_status').then((s) => active && setStatus((cur) => cur ?? s));
    return () => {
      active = false;
      void unlisten.then((f) => f());
    };
  }, []);

  return <main data-brain-status={status?.kind ?? 'unknown'}>{status?.kind ?? '…'}</main>;
}
