/** Settings of the real-app tasks (« Applications » section). The core checks every value again. */

export type WhatsappClient = 'auto' | 'desktop' | 'web';
export type RecapScreen = 'announce' | 'off';
export type BannerApp = 'gmail' | 'whatsapp';
export type Banners = Readonly<Record<BannerApp, boolean>>;

export type TaskSettings = {
  whatsappClient: WhatsappClient;
  recapScreen: RecapScreen;
  voiceConfirm: boolean;
  banners: Banners;
};

export const TASK_KEYS = {
  whatsappClient: 'tasks.whatsapp_client',
  recapScreen: 'tasks.recap_screen',
  voiceConfirm: 'tasks.voice_confirm',
  banners: 'tasks.banners',
} as const;

export const WHATSAPP_CLIENTS: readonly WhatsappClient[] = ['auto', 'desktop', 'web'];
export const RECAP_SCREENS: readonly RecapScreen[] = ['announce', 'off'];
export const BANNER_APPS: readonly BannerApp[] = ['gmail', 'whatsapp'];

export const TASK_DEFAULTS: TaskSettings = {
  whatsappClient: 'auto',
  recapScreen: 'announce',
  voiceConfirm: true,
  banners: { gmail: true, whatsapp: true },
};

const oneOf = <T extends string>(allowed: readonly T[], v: unknown, fallback: T): T =>
  allowed.includes(v as T) ? (v as T) : fallback;

/** Stored values (by key) to settings; each invalid or missing value falls back to its default alone. */
export function taskSettingsFromRaw(raw: Readonly<Record<string, unknown>>): TaskSettings {
  const banners = raw[TASK_KEYS.banners];
  const switches = banners && typeof banners === 'object' ? (banners as Record<string, unknown>) : {};
  const voice = raw[TASK_KEYS.voiceConfirm];
  return {
    whatsappClient: oneOf(WHATSAPP_CLIENTS, raw[TASK_KEYS.whatsappClient], TASK_DEFAULTS.whatsappClient),
    recapScreen: oneOf(RECAP_SCREENS, raw[TASK_KEYS.recapScreen], TASK_DEFAULTS.recapScreen),
    // Same reading as the core: on when never set, otherwise only `true` (a bad value shows off, as applied).
    voiceConfirm: voice === undefined || voice === null ? TASK_DEFAULTS.voiceConfirm : voice === true,
    // Same reading as the brain: on unless explicitly `false`.
    banners: { gmail: switches.gmail !== false, whatsapp: switches.whatsapp !== false },
  };
}

/** One banner switch changed, the other kept. */
export const withBanner = (banners: Banners, app: BannerApp, on: boolean): Banners => ({ ...banners, [app]: on });

/** A standing send grant as the core lists it (no recipient, no text). */
export type SendGrantItem = { automationId: string; grantId: string; appName: string; createdAt: number };

type GrantInvoke = <T>(cmd: 'send_grants_list' | 'send_grant_revoke', args?: Record<string, unknown>) => Promise<T>;

/** The grants the core holds (`null`: its index is unavailable). */
export const listSendGrants = (invoke: GrantInvoke) => invoke<SendGrantItem[] | null>('send_grants_list');

/** « Retirer »: the core deletes the grant; then the list as the core now holds it. */
export async function revokeSendGrant(invoke: GrantInvoke, automationId: string): Promise<SendGrantItem[] | null> {
  await invoke<void>('send_grant_revoke', { automationId });
  return listSendGrants(invoke);
}

type SetInvoke = (cmd: 'settings_set', args: { key: string; value: unknown }) => Promise<unknown>;

/** Writes run one after the other, in click order, so two quick changes cannot overwrite each other. */
export function createSaver(invoke: SetInvoke): (key: string, value: unknown) => Promise<void> {
  let last: Promise<unknown> = Promise.resolve();
  return (key, value) => {
    const next = last.catch(() => undefined).then(() => invoke('settings_set', { key, value }));
    last = next;
    return next.then(() => undefined);
  };
}
