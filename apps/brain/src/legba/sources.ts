import { sourcePolicySchema, type SourcePolicy } from '@ifa/protocol';
import { z } from 'zod';
import type { SettingsReader } from '../tools/types.js';

export type { SourcePolicy };

/** Sources the settings show a three-way control for. Any other `[a-z_]{1,32}` source is accepted. */
export const KNOWN_SOURCES = ['activity', 'calendar', 'files', 'gmail', 'messages', 'mail', 'screen', 'weather', 'whatsapp'] as const;

/** Every source not listed is `online`. */
export const DEFAULT_SOURCE_POLICY: Readonly<Record<string, SourcePolicy>> = { whatsapp: 'local', activity: 'local' };

const APP_SOURCES: Readonly<Record<string, string>> = {
  'net.whatsapp.WhatsApp': 'whatsapp',
  'com.apple.MobileSMS': 'messages',
  'com.apple.mail': 'mail',
};

const SOURCE_RE = /^[a-z_]{1,32}$/;
const recordSchema = z.record(z.string(), z.unknown());
const legacySchema = z.array(z.string().regex(SOURCE_RE));

/** Valid entries of a record setting; an invalid key or value is dropped, the rest kept. */
function entries<V>(raw: unknown, key: z.ZodType<string>, value: z.ZodType<V>): [string, V][] {
  const parsed = recordSchema.safeParse(raw);
  if (!parsed.success) return [];
  return Object.entries(parsed.data).flatMap(([k, v]) => {
    const pv = value.safeParse(v);
    return key.safeParse(k).success && pv.success ? [[k, pv.data] as [string, V]] : [];
  });
}

/**
 * `privacy.sources` over the defaults. Absent (or not a record) with the legacy
 * `privacy.local_only_sources` list set: the listed sources are `local` on top of the
 * defaults (the stricter wins, so WhatsApp stays local).
 */
export function readSourcePolicies(settings: SettingsReader): Record<string, SourcePolicy> {
  // No prototype: a source named like `__proto__` or `constructor` is a plain key.
  const policies: Record<string, SourcePolicy> = Object.create(null);
  const raw = settings.get('privacy.sources');
  const legacy = legacySchema.safeParse(settings.get('privacy.local_only_sources'));
  Object.assign(policies, DEFAULT_SOURCE_POLICY);
  if (!recordSchema.safeParse(raw).success && legacy.success) {
    // Every default is `local`, so `local` here is never looser than the default.
    for (const source of legacy.data) policies[source] = 'local';
  } else {
    for (const [k, v] of entries(raw, z.string().regex(SOURCE_RE), sourcePolicySchema)) policies[k] = v;
  }
  for (const source of KNOWN_SOURCES) policies[source] ??= 'online';
  return policies;
}

/** A source that is a way of reading another one also obeys that one's policy (the stricter wins). */
/** A run of an automation that touched a local-only source: its result never leaves the Mac, whatever the settings. */
export const AUTOMATION_LOCAL_SOURCE = 'automation_local';

/** Sources forced local whatever the settings say (activity: owner decision, step 7); `refuse` still wins. */
export const ALWAYS_LOCAL_ONLY: readonly string[] = ['activity'];

export const POLICY_PARENT: Readonly<Record<string, string>> = { google_calendar_web: 'calendar' };
const STRICTNESS: Readonly<Record<SourcePolicy, number>> = { online: 0, local: 1, refuse: 2 };

export function sourcePolicy(settings: SettingsReader, source: string): SourcePolicy {
  const policies = readSourcePolicies(settings);
  const of = (s: string): SourcePolicy => (Object.hasOwn(policies, s) ? policies[s]! : 'online');
  const own = of(source);
  if (source === AUTOMATION_LOCAL_SOURCE || ALWAYS_LOCAL_ONLY.includes(source)) return own === 'refuse' ? 'refuse' : 'local';
  if (!Object.hasOwn(POLICY_PARENT, source)) return own;
  const parent = of(POLICY_PARENT[source]!);
  return STRICTNESS[parent] > STRICTNESS[own] ? parent : own;
}

/**
 * Source of the content shown by an app (the `sourceOverride` of a screen observation): its own
 * source for a known app, else null.
 */
export function sourceForApp(bundleId: string, _settings: SettingsReader): string | null {
  return Object.hasOwn(APP_SOURCES, bundleId) ? APP_SOURCES[bundleId]! : null;
}
