import type { AgentEventMessage } from '@ifa/protocol';

/** After the core stops posting synthetic input, the card stays disarmed this long (core: 1 s). */
export const SYNTHETIC_TAIL_MS = 1_000;

/** Error of `agent_confirm` while the core posts synthetic input (the card stays). */
export const CONFIRM_INPUT_BUSY_ERROR = 'saisie automatique en cours';

/** Outcome of `screen_fill_answer`: refused during synthetic input (the request stays open), or closed. */
export function fillReply(result: { ok: boolean } | { error: unknown }): 'input_busy' | 'closed' {
  return 'error' in result && result.error === CONFIRM_INPUT_BUSY_ERROR ? 'input_busy' : 'closed';
}

export const STEPS_MIN = 5;
export const STEPS_MAX = 60;

/** Committed text of the max-steps field, clamped to 5..60 (`null`: not a whole number). */
export function clampSteps(text: string): number | null {
  const n = text.trim() === '' ? NaN : Number(text);
  return Number.isInteger(n) ? Math.min(STEPS_MAX, Math.max(STEPS_MIN, n)) : null;
}

/** Code asked by the core in the bubble (`fill_request`). */
export interface FillRequest {
  requestId: string;
  prompt: string;
  app: string;
  host: string | null;
  visible: boolean;
}

/** Standing send grant card written by the core (`grant_request`): its text, one Touch ID button. */
export interface GrantRequest {
  requestId: string;
  text: string;
}

/** What the bubble shows of a screen session. */
export interface ScreenUiState {
  /** `paused`: suspicious content seen, the owner decides on the card that follows. */
  session: 'off' | 'running' | 'paused';
  step: number | null;
  /** Action in progress, as summarised by the brain (cleaned by the core; plain text). */
  summary: string | null;
  /** Latest preview from the core, bound to the card it was made for. */
  preview: { requestId: string; base64: string } | null;
  fill: FillRequest | null;
  grant: GrantRequest | null;
  /** The core is posting synthetic input. */
  input: boolean;
}

export const initialScreen: ScreenUiState = {
  session: 'off',
  step: null,
  summary: null,
  preview: null,
  fill: null,
  grant: null,
  input: false,
};

type ScreenKinds =
  | 'screen'
  | 'confirm'
  | 'confirm_preview'
  | 'confirm_closed'
  | 'fill_request'
  | 'fill_closed'
  | 'grant_request'
  | 'grant_closed'
  | 'screen_input';
export type ScreenEvent = Extract<AgentEventMessage, { kind: ScreenKinds }>;

const BASE64 = /^[A-Za-z0-9+/]+={0,2}$/;

/** Next screen state after an event of the turn. Pure. */
export function reduceScreen(s: ScreenUiState, ev: ScreenEvent): ScreenUiState {
  switch (ev.kind) {
    case 'screen':
      switch (ev.state) {
        case 'started':
          return { ...s, session: 'running', step: null, summary: null };
        case 'step':
          return { ...s, session: 'running', step: ev.step ?? s.step, summary: ev.summary ?? null };
        case 'paused':
          return { ...s, session: 'paused' };
        case 'ended':
          return { ...s, session: 'off', step: null, summary: null, input: false };
      }
    case 'confirm':
      // A new card: a preview made for another one is never kept.
      return s.preview && s.preview.requestId !== ev.requestId ? { ...s, preview: null } : s;
    case 'confirm_preview':
      if (!BASE64.test(ev.preview.base64)) return s;
      return { ...s, preview: { requestId: ev.requestId, base64: ev.preview.base64 } };
    case 'confirm_closed':
      return s.preview?.requestId === ev.requestId ? { ...s, preview: null } : s;
    case 'fill_request':
      return {
        ...s,
        fill: { requestId: ev.requestId, prompt: ev.prompt, app: ev.app, host: ev.host, visible: ev.visible },
      };
    case 'fill_closed':
      return s.fill?.requestId === ev.requestId ? { ...s, fill: null } : s;
    case 'grant_request':
      return { ...s, grant: { requestId: ev.requestId, text: ev.text } };
    case 'grant_closed':
      return s.grant?.requestId === ev.requestId ? { ...s, grant: null } : s;
    case 'screen_input':
      return { ...s, input: ev.active };
  }
}

/** Image of the card `requestId` (data URL), only if the preview was made for it. */
export function previewFor(s: ScreenUiState, requestId: string | null | undefined): string | null {
  if (!requestId || s.preview?.requestId !== requestId) return null;
  return `data:image/jpeg;base64,${s.preview.base64}`;
}

/** Hosts accepted for the denied-sites list (the core normalises them further). */
const HOST = /^[a-z0-9.-]{1,253}$/;

/** Parses the denied-sites text, one host per line: the hosts, or the invalid lines. */
export function parseDeniedHosts(text: string): { hosts: string[]; invalid: string[] } {
  const lines = text
    .split('\n')
    .map((l) => l.trim().toLowerCase())
    .filter(Boolean);
  const invalid = lines.filter((l) => !HOST.test(l));
  return { hosts: invalid.length ? [] : [...new Set(lines)], invalid };
}

export type PermissionName = 'screenRecording' | 'accessibility';
export type PermissionState = 'granted' | 'denied' | 'unsupported';
export type PermissionStatus = Record<PermissionName, PermissionState>;

type Invoke = <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;

/** Reads both permissions, never prompting (on open and when the window regains focus). */
export function readPermissions(invoke: Invoke): Promise<PermissionStatus> {
  return invoke<PermissionStatus>('screen_permissions');
}

/** The owner's click on « Autoriser »: the only path to a macOS prompt. */
export function requestPermission(invoke: Invoke, p: PermissionName): Promise<void> {
  return invoke<void>('screen_request_permission', { p });
}
