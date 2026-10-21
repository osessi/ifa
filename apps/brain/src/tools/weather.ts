import { z } from 'zod';
import { ToolError, type ToolCtx, type ToolDeps, type ToolSpec } from './types.js';
import { wmoLabel } from './wmo.fr.js';

/** Délai total d'une demande météo (géocodage + prévision). */
export const WEATHER_TIMEOUT_MS = 8_000;

const GEOCODE_URL = 'https://geocoding-api.open-meteo.com/v1/search';
const FORECAST_URL = 'https://api.open-meteo.com/v1/forecast';

const input = z.object({
  place: z.string().trim().min(1).max(100).optional().describe("Ville ; par défaut celle de l'utilisateur."),
  day: z
    .string()
    .regex(/^(?:today|tomorrow|\d{4}-\d{2}-\d{2})$/)
    .optional()
    .describe("'today' (défaut), 'tomorrow' ou une date AAAA-MM-JJ dans les 6 jours qui suivent."),
});
type Input = z.infer<typeof input>;

export interface Weather {
  place: string;
  country?: string;
  day: string;
  min: number | null;
  max: number | null;
  /** Probabilité de pluie maximale du jour, en %. */
  rain: number | null;
  sky: string;
  /** Conditions actuelles, pour aujourd'hui seulement. */
  now?: { temperature: number | null; sky: string };
}

const geocodeSchema = z.object({
  results: z
    .array(
      z.object({
        name: z.string(),
        latitude: z.number(),
        longitude: z.number(),
        country: z.string().optional(),
      }),
    )
    .optional(),
});

/** Place names that may be read aloud (weather is speech-safe): letters, spaces, ' ’ . - only. */
const PLACE_NAME = /^[\p{L}\p{M} '’.-]{1,40}$/u;
const validName = (name: string | undefined) => (name !== undefined && PLACE_NAME.test(name) ? name : undefined);

const series = z.array(z.number().nullable());
const forecastSchema = z.object({
  current: z.object({ temperature_2m: z.number().nullable(), weather_code: z.number().nullable() }).optional(),
  daily: z.object({
    time: z.array(z.string()),
    temperature_2m_max: series,
    temperature_2m_min: series,
    precipitation_probability_max: series,
    weather_code: series,
  }),
});

/** Requête interrompue : annulée par l'utilisateur (tour annulé) ou délai dépassé. */
function interrupted(cancel: AbortSignal): ToolError {
  return cancel.aborted
    ? new ToolError('cancelled', 'Demande annulée.')
    : new ToolError('timeout', 'Le service météo ne répond pas.');
}

async function getJson<T>(
  deps: ToolDeps,
  url: string,
  schema: z.ZodType<T>,
  signals: { cancel: AbortSignal; any: AbortSignal },
): Promise<T> {
  let res: Response;
  try {
    res = await deps.fetch(url, { signal: signals.any, headers: { accept: 'application/json' } });
  } catch {
    if (signals.any.aborted) throw interrupted(signals.cancel);
    throw new ToolError('network', 'Service météo injoignable.');
  }
  if (!res.ok) throw new ToolError('network', 'Service météo indisponible.');
  let body: unknown;
  try {
    body = await res.json();
  } catch {
    // Interruption pendant la lecture du corps : même issue que pendant la requête.
    if (signals.any.aborted) throw interrupted(signals.cancel);
    throw new ToolError('network', 'Réponse météo illisible.');
  }
  const parsed = schema.safeParse(body);
  if (!parsed.success) throw new ToolError('network', 'Réponse météo illisible.');
  return parsed.data;
}

export function weatherTool(deps: ToolDeps): ToolSpec<Input, Weather> {
  return {
    name: 'weather_get',
    description:
      "Météo d'une ville pour aujourd'hui, demain ou une date des 6 jours suivants : températures minimale et " +
      "maximale, probabilité de pluie, ciel. Sans ville, celle de l'utilisateur ; si elle est inconnue, l'erreur " +
      "place_required invite à lui demander la ville.",
    risk: 'read',
    sideEffects: false,
    output: 'untrusted',
    source: 'weather',
    // La ville part vers le service météo.
    egress: true,
    input,
    timeoutMs: WEATHER_TIMEOUT_MS,
    summarize: (i) => (i.place ? `Météo à ${i.place}` : 'Météo'),
    async run(i: Input, ctx: ToolCtx) {
      const home = deps.settings.get('user.home_city');
      const place = i.place ?? (typeof home === 'string' && home.trim() !== '' ? home.trim() : undefined);
      if (!place) throw new ToolError('place_required', 'Pour quelle ville ?');
      const signals = { cancel: ctx.signal, any: AbortSignal.any([ctx.signal, AbortSignal.timeout(WEATHER_TIMEOUT_MS)]) };

      const query = new URLSearchParams({ name: place, count: '1', language: 'fr', format: 'json' });
      const geo = await getJson(deps, `${GEOCODE_URL}?${query}`, geocodeSchema, signals);
      const hit = geo.results?.[0];
      if (!hit) throw new ToolError('not_found', 'Lieu introuvable.');

      const url =
        `${FORECAST_URL}?latitude=${hit.latitude}&longitude=${hit.longitude}` +
        '&current=temperature_2m,weather_code' +
        '&daily=temperature_2m_max,temperature_2m_min,precipitation_probability_max,weather_code' +
        '&timezone=auto&forecast_days=7';
      const { daily, current } = await getJson(deps, url, forecastSchema, signals);

      // Jours dans le fuseau du lieu (timezone=auto) : aujourd'hui est le premier.
      const day = i.day ?? 'today';
      const index = day === 'today' ? 0 : day === 'tomorrow' ? 1 : daily.time.indexOf(day);
      const date = daily.time[index];
      if (index < 0 || date === undefined) {
        throw new ToolError('day_out_of_range', 'Prévision disponible pour les 7 prochains jours seulement.');
      }
      const at = (s: (number | null)[]) => s[index] ?? null;
      const country = validName(hit.country);
      const out: Weather = {
        // The geocoder's text is external: anything but a plain name gives way to the requested place.
        place: validName(hit.name) ?? place,
        ...(country ? { country } : {}),
        day: date,
        min: at(daily.temperature_2m_min),
        max: at(daily.temperature_2m_max),
        rain: at(daily.precipitation_probability_max),
        sky: wmoLabel(at(daily.weather_code)),
      };
      if (index === 0 && current) {
        out.now = { temperature: current.temperature_2m, sky: wmoLabel(current.weather_code) };
      }
      return out;
    },
  };
}
