import type { AxNode, ScreenAction, ScreenRisk } from '@ifa/protocol';
import { ScreenErrorCode } from '@ifa/protocol';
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
  /** Error thrown by the next `screen.act` calls, in order. */
  actErrors?: number[];
  permissions?: 'granted' | 'denied';
  /** Called on each `screen.act` (tests: interrupt mid-run). */
  onAct?: () => void;
  /** Owner's answer to Touch ID (default approved). */
  biometric?: 'approved' | 'denied';
}

export interface FakeScreenCore extends CoreClient {
  calls: { method: string; params: Record<string, unknown> }[];
  screen(): string;
  /** A stored password the core types itself; never returned by any method. */
  readonly password: string;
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

const ORDER: ScreenRisk[] = ['navigate', 'input', 'consequential', 'financial'];
const max = (a: ScreenRisk, b?: ScreenRisk) => (b && ORDER.indexOf(b) > ORDER.indexOf(a) ? b : a);

/** Fake core for the screen loop: JSON screens that react to actions; no OS, no prompt. */
export function fakeScreenCore(opts: FakeScreenOptions): FakeScreenCore {
  let current = opts.start;
  let snap = 0;
  const actErrors = [...(opts.actErrors ?? [])];
  const calls: FakeScreenCore['calls'] = [];
  const password = 'hunter2-fake-password';
  const screen = () => opts.screens[current]!;
  const nodes = () => screen().nodes.map(node);
  /** Like the core: the risk of the node aimed at; a point with no node under it fails closed. */
  const riskOf = (action: ScreenAction): { risk: ScreenRisk; reason: string; label: string | null } => {
    const target = 'target' in action ? action.target : action.kind === 'drag' ? action.to : null;
    const base: ScreenRisk = action.kind === 'type' ? 'input' : 'navigate';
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
        return { sessionId: 'sess-1' };
      case 'screen.session.end':
        return { ok: true };
      case 'screen.observe': {
        snap++;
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
      case 'system.open':
        move({ kind: 'open_app' });
        return { ok: true };
      default:
        throw new Error(`unexpected core call ${method}`);
    }
  };
  return { calls, screen: () => current, password, request: request as CoreClient['request'] };
}
