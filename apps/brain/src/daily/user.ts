import type { SettingsReader } from '../tools/types.js';

// The owner's settings shared by the session greeting and the recap (a leaf: imports neither).

const FIRST_NAME_RE = /^[\p{L}][\p{L} '’-]{0,39}$/u;

/** `user.first_name` when it is 1–40 characters shaped like a name; null otherwise. */
export function firstNameSetting(settings: SettingsReader): string | null {
  const v = settings.get('user.first_name');
  return typeof v === 'string' && v.length <= 40 && FIRST_NAME_RE.test(v) ? v : null;
}
