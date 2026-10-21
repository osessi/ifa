import type { SettingsReader } from '../tools/types.js';

// The owner's settings shared by the session greeting and the recap (a leaf: imports neither).

const FIRST_NAME_RE = /^[\p{L}][\p{L} '’-]{0,39}$/u;

/** `user.first_name` when it is 1–40 characters shaped like a name; null otherwise. */
export function firstNameSetting(settings: SettingsReader): string | null {
  const v = settings.get('user.first_name');
  return typeof v === 'string' && v.length <= 40 && FIRST_NAME_RE.test(v) ? v : null;
}

// Letters (with their accents), spaces, apostrophes, hyphens and dots: the value goes to the geocoder and on recap cards.
const HOME_CITY_RE = /^[\p{L}][\p{L}\p{M} '’.-]{0,79}$/u;

/** Trimmed `user.home_city` when it is 1–80 characters shaped like a city name; null otherwise (as if unset). */
export function homeCitySetting(settings: SettingsReader): string | null {
  const v = settings.get('user.home_city');
  if (typeof v !== 'string') return null;
  const city = v.trim();
  return HOME_CITY_RE.test(city) ? city : null;
}
