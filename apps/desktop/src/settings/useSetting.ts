import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { notifySave } from '../ui/SaveToast';

/**
 * A brain setting read once (`undefined` until read, `fallback` when unreadable) and written
 * through `settings_set` (or `write`, the setup's `setup_set`); the shown value changes only once the write succeeded, and the window's
 * save toast tells the outcome.
 */
export function useSetting<T>(key: string, parse: (v: unknown) => T, write: (key: string, value: unknown) => Promise<unknown> = (k, v) => invoke('settings_set', { key: k, value: v })) {
  const [value, setValue] = useState<T | undefined>(undefined);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    invoke<unknown>('settings_get', { key })
      .then((v) => setValue(parse(v)))
      .catch(() => setValue(parse(null)));
  }, [key]); // `parse` is a constant of each call site
  const save = (next: T) =>
    write(key, next).then(
      () => {
        setValue(next);
        setFailed(false);
        notifySave('saved');
      },
      () => {
        setFailed(true);
        notifySave('failed');
      },
    );
  return { value, save, failed };
}
