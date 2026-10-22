import type { AxNode, ScreenAction, ScreenRisk } from '@ifa/protocol';
import { GRANT_REFUSED, ScreenErrorCode } from '@ifa/protocol';
import { RemoteError } from '../../src/rpc/server.js';
import type { CoreClient } from '../../src/tools/types.js';

/** One simulated screen: what `screen.observe` returns, and the core's risk per element. */
export interface FakeScreen {
  app?: { bundleId: string | null; name: string };
  title?: string | null;
  url?: string | null;
  /** The core's tag: source of a local-only app or page, and whether only an on-device model may see it. */
  source?: string | null;
  localOnly?: boolean;
  nodes: Partial<AxNode>[];
  /** Core risk per element id (default `navigate`). */
  risk?: Record<number, ScreenRisk>;
}

export interface FakeScreenOptions {
  screens: Record<string, FakeScreen>;
  start: string;
  /** Next screen after an action on `screen` (same name or undefined: nothing changes). */
  next?: (screen: string, action: ScreenAction | { kind: 'fill_credential' | 'fill_from_user' | 'open_app' } | { kind: 'open_url'; url: string }) => string | undefined;
  /** Screen shown from the `n`-th `screen.observe` on (a page that loads over time). */
  observed?: (n: number, screen: string) => string | undefined;
  /** Error thrown by the next `screen.act` calls, in order. */
  actErrors?: number[];
  permissions?: 'granted' | 'denied';
  /** Called on each `screen.act` (tests: interrupt mid-run). */
  onAct?: () => void;
  /** Owner's answer to Touch ID (default approved). */
  biometric?: 'approved' | 'denied';
  /** Clock of the synthetic-input guard (default `Date.now`). */
  now?: () => number;
  /** The core's answer to `grants.standing` (default: no grant), and whether `grants.create` succeeds. */
  standing?: (params: Record<string, unknown>) => unknown;
  grantCreate?: 'ok' | 'refused';
}

/** A Legba card as the core sees it (the `confirm` event). */
export interface FakeCard {
  action?: { tool: string; params: Record<string, unknown> };
  clickOnly?: true;
}
/** A spoken answer after the wake word; `verified`: the owner's voiceprint matched. */
export interface FakeUtterance {
  text: string;
  verified: boolean;
  atMs: number;
}

export interface FakeScreenCore extends CoreClient {
  calls: { method: string; params: Record<string, unknown> }[];
  screen(): string;
  /** A stored password the core types itself; never returned by any method. */
  readonly password: string;
  /** Like the core's send card (Task 3): the target, then the live text of the window's fields. */
  card(action: ScreenAction): string;
  /**
   * Like `voice_confirm::route` (Task 9): a verified closed-set answer on a `consequential`
   * `screen.act` card that is not click-only; « oui » is dropped (`null`, the card stays) during
   * Ifa's synthetic input and 1 s after it. `approve` comes with the token `voice-token`.
   */
  voiceAnswer(card: FakeCard, u: FakeUtterance): 'approve' | 'refuse' | null;
  /** When Ifa last posted synthetic input (`screen.act`), on the `now` clock. */
  lastInputAt(): number;
}

const node = (n: Partial<AxNode>, i: number): AxNode => ({
  id: n.id ?? i,
  role: n.role ?? 'AXButton',
  label: n.label ?? '',
  value: n.value ?? null,
  secure: n.secure ?? false,
  frame: n.frame ?? { x: 10 * i, y: 20, w: 80, h: 24 },
  enabled: true,
  focused: false,
  pressable: n.pressable ?? true,
  depth: 1,
  ...(n.masked ? { masked: true } : {}),
});

/** The fake capture: a 2x image of a 400x300 pt region. */
const IMAGE = { width: 800, height: 600 };
const REGION = { x: 0, y: 0, w: 400, h: 300 };

/** Like the core's allowlist (`crates/ifa-screen/src/open.rs`): these open without a card. */
const CATALOG_STARTS = ['https://mail.google.com/mail/u/0/#inbox', 'https://web.whatsapp.com/', 'https://calendar.google.com/calendar/r/agenda', 'https://www.youtube.com/'];

/** The core's synthetic-input tail (`SYNTHETIC_INPUT_TAIL`). */
const SYNTHETIC_INPUT_TAIL_MS = 1000;
const VOICE_YES = new Set(['oui', 'oui envoie', 'envoie', 'envoie-le', 'vas-y', 'confirme', "c'est bon"]);
const VOICE_NO = new Set(['non', 'annule', "n'envoie pas", 'stop']);
const foldVoice = (s: string) =>
  s
    .normalize('NFD')
    .replace(/\p{M}/gu, '')
    .toLowerCase()
    .replace(/[’]/g, "'")
    .replace(/[.!?,]/g, '')
    .trim()
    .replace(/\s+/g, ' ');
const FIELD_ROLES = new Set(['AXTextField', 'AXTextArea', 'AXSearchField', 'AXComboBox']);

const ORDER: ScreenRisk[] = ['navigate', 'input', 'consequential', 'financial'];
const max = (a: ScreenRisk, b?: ScreenRisk) => (b && ORDER.indexOf(b) > ORDER.indexOf(a) ? b : a);

/** Fake core for the screen loop: JSON screens that react to actions; no OS, no prompt. */
export function fakeScreenCore(opts: FakeScreenOptions): FakeScreenCore {
  let current = opts.start;
  let snap = 0;
  const actErrors = [...(opts.actErrors ?? [])];
  const calls: FakeScreenCore['calls'] = [];
  const password = 'hunter2-fake-password';
  const clock = opts.now ?? Date.now;
  let lastInput = -Infinity;
  const screen = () => opts.screens[current]!;
  const nodes = () => screen().nodes.map(node);
  /** Like the core: the risk of the node aimed at; a point with no node under it fails closed. */
  const riskOf = (action: ScreenAction): { risk: ScreenRisk; reason: string; label: string | null } => {
    const target = 'target' in action ? action.target : action.kind === 'drag' ? action.to : null;
    const base: ScreenRisk = action.kind === 'type' ? 'input' : 'navigate';
    // Like the core's `enter_in_field`. shortcut: only a message box (AXTextArea) holding text counts, not the core's focus rules.
    if (action.kind === 'key' && action.keys === 'Enter' && nodes().some((n) => n.role === 'AXTextArea' && (n.value ?? '') !== '')) {
      return { risk: 'consequential', reason: 'enter_in_field', label: null };
    }
    if (!target) return { risk: base, reason: 'fake', label: null };
    const n =
      target.kind === 'element'
        ? nodes().find((x) => x.id === target.id)
        : [...nodes()].reverse().find((x) => {
            // Like the core: a point is in image pixels, node frames in points.
            const px = REGION.x + (target.x * REGION.w) / IMAGE.width;
            const py = REGION.y + (target.y * REGION.h) / IMAGE.height;
            return px >= x.frame.x && px < x.frame.x + x.frame.w && py >= x.frame.y && py < x.frame.y + x.frame.h;
          });
    if (!n) return target.kind === 'point' ? { risk: 'consequential', reason: 'unknown_target', label: null } : { risk: base, reason: 'fake', label: null };
    return { risk: max(base, screen().risk?.[n.id]), reason: 'fake', label: n.label };
  };
  const move = (action: Parameters<NonNullable<FakeScreenOptions['next']>>[1]) => {
    const to = opts.next?.(current, action);
    const changed = to !== undefined && to !== current;
    if (to !== undefined) current = to;
    return changed;
  };
  const request = async (method: string, params: Record<string, unknown> = {}): Promise<unknown> => {
    calls.push({ method, params: structuredClone(params) });
    switch (method) {
      case 'screen.permissions':
        return { screenRecording: opts.permissions ?? 'granted', accessibility: opts.permissions ?? 'granted' };
      case 'screen.session.start':
        // Like the core: a grant only for an automation's run (here: whenever `standing` is set).
        return { sessionId: 'sess-1', standingGrant: params.automation !== undefined && opts.standing !== undefined };
      case 'screen.session.end':
        return { ok: true };
      case 'screen.observe': {
        snap++;
        current = opts.observed?.(snap, current) ?? current;
        const s = screen();
        return {
          snapshotId: `snap-${snap}`,
          app: s.app ?? { bundleId: 'com.apple.Safari', name: 'Safari' },
          windowTitle: s.title ?? current,
          url: s.url ?? null,
          masked: false,
          source: s.source ?? null,
          localOnly: s.localOnly ?? false,
          image: params.image ? { mime: 'image/jpeg', base64: Buffer.from(`img-${snap}`).toString('base64'), ...IMAGE, region: REGION } : null,
          ax: params.ax ? s.nodes.map(node) : null,
          axTruncated: false,
        };
      }
      case 'screen.classify': {
        const { risk, reason, label } = riskOf(params.action as ScreenAction);
        return { risk, reason, targetLabel: label };
      }
      case 'screen.act': {
        opts.onAct?.();
        if (params.snapshotId !== `snap-${snap}`) throw new RemoteError(ScreenErrorCode.StaleSnapshot, 'stale');
        const code = actErrors.shift();
        if (code !== undefined) throw new RemoteError(code, 'fake error');
        const action = params.action as ScreenAction;
        const risk = max(riskOf(action).risk, params.declaredRisk as ScreenRisk | undefined);
        if ((risk === 'consequential' || risk === 'financial') && !params.approval) {
          throw new RemoteError(ScreenErrorCode.ApprovalRequired, 'approval required');
        }
        lastInput = clock();
        const changed = move(action);
        return { changed, globalRatio: changed ? 0.5 : 0, localRatio: null };
      }
      case 'screen.open_url': {
        const url = String(params.url);
        if (!url.startsWith('https://')) throw new RemoteError(-32602, 'invalid url');
        if (!CATALOG_STARTS.includes(url) && !params.approval) throw new RemoteError(ScreenErrorCode.ApprovalRequired, 'approval required');
        move({ kind: 'open_url', url });
        return { ok: true };
      }
      case 'auth.biometric':
        return opts.biometric === 'denied' ? { ok: false } : { ok: true, token: 'bio-token' };
      case 'credentials.list':
        return { accounts: ['me@example.test'] };
      case 'screen.fill_credential':
        if (!params.approval) throw new RemoteError(ScreenErrorCode.ApprovalRequired, 'approval required');
        return { changed: move({ kind: 'fill_credential' }) };
      case 'screen.fill_from_user':
        return { filled: move({ kind: 'fill_from_user' }) };
      case 'apps.resolve':
        return { bundleId: `com.apple.${String(params.name)}`, path: `/Applications/${String(params.name)}.app` };
      case 'grants.create':
        if (opts.grantCreate === 'refused') throw new RemoteError(GRANT_REFUSED, 'refused');
        return { grantId: 'grant-1' };
      case 'grants.revoke':
        return { ok: true };
      case 'grants.sync':
        return { revoked: 0 };
      case 'grants.standing':
        return opts.standing ? opts.standing(params) : { approved: false, reason: 'no_grant' };
      case 'system.open':
        move({ kind: 'open_app' });
        return { ok: true };
      default:
        throw new Error(`unexpected core call ${method}`);
    }
  };
  const card = (action: ScreenAction) => {
    const fields = nodes().filter((n) => FIELD_ROLES.has(n.role) && !n.secure && !n.masked && (n.value ?? '') !== '');
    return [riskOf(action).label ?? action.kind, ...fields.map((n) => `${n.label} : ${n.value}`)].join('\n');
  };
  const voiceAnswer = (c: FakeCard, u: FakeUtterance): 'approve' | 'refuse' | null => {
    const text = foldVoice(u.text);
    const answer = VOICE_YES.has(text) ? 'approve' : VOICE_NO.has(text) ? 'refuse' : null;
    if (!u.verified || answer === null || c.clickOnly || c.action?.tool !== 'screen.act') return null;
    if (riskOf(c.action.params.action as ScreenAction).risk !== 'consequential') return null;
    if (answer === 'approve' && u.atMs - lastInput < SYNTHETIC_INPUT_TAIL_MS) return null;
    return answer;
  };
  return { calls, screen: () => current, password, request: request as CoreClient['request'], card, voiceAnswer, lastInputAt: () => lastInput };
}
