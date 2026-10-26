import { agentEventSchema, type AgentEventMessage, type BrainStatus, type Risk, type Role, type Trigger } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { CONFIRM_INPUT_BUSY_ERROR, initialScreen, reduceScreen, type ScreenUiState } from '../screen/screenStore';

/** Délais de la bulle et de l'orbe (spec §12). */
export const HIDE_AFTER_MS = 8_000;
export const UNDO_WINDOW_MS = 30_000;
export const ERROR_ORB_MS = 4_000;
/** Délai avant que « Confirmer » / « Refuser » deviennent cliquables (le cœur exige 700 ms). */
export const CONFIRM_ARM_MS = 800;

export type AgentPhase = 'idle' | 'routing' | 'thinking' | 'acting' | 'confirming' | 'done' | 'error';

export interface ConfirmCard {
  requestId: string;
  tool: string;
  /** Rédigé par le cœur pour une action protégée ; affiché en texte brut. */
  summary: string;
  risk: Risk;
  untrusted: boolean;
  /** Échéance, en millisecondes depuis l'époque Unix. */
  expiresAt: number;
  /** Send card, written by the core: each part shown in its own element, as plain text. */
  place?: { app: string; title: string | null };
  typed?: {
    /** Live value of the field that will be sent; `null`: not verifiable. */
    message?: { text: string; chars: number; complete: boolean } | null;
    items: { kind: 'typed' | 'pending'; text: string; chars: number; complete: boolean }[];
    omitted: number;
    unlogged?: boolean;
  };
  /** Who receives the send (`null`: not verifiable), and the mail's subject. */
  recipients?: { field: 'to' | 'cc' | 'bcc' | 'chat'; text: string }[] | null;
  subject?: string | null;
  /** Written by the core: the owner may answer « Ifa, oui » / « Ifa, non » out loud. */
  voice?: boolean;
}

export interface UndoOffer {
  callId: string;
  tool: string;
}

export type Notice = 'cap_reached' | 'fallback_local' | 'trigger_rate_limited';

/** Ce que la bulle et l'orbe montrent du tour en cours. */
export interface AgentUiState {
  /** Dernier état connu du cerveau (`null` : pas encore reçu). */
  brain: BrainStatus['kind'] | null;
  turnId: string | null;
  phase: AgentPhase;
  /** Texte en flux, remplacé par la réponse finale. */
  text: string;
  /** Réponse finale non affichée (`done.show` faux). */
  answerHidden: boolean;
  route: { role: Role; provider: string; model: string; online: boolean } | null;
  confirm: ConfirmCard | null;
  suspicious: boolean;
  notices: Notice[];
  undo: UndoOffer | null;
  undoResult: 'restored' | 'failed' | null;
  /** Réponse à une confirmation non transmise (demande expirée, inconnue, cerveau relancé). */
  confirmLost: boolean;
  error: { code: string; message: string } | null;
  /** What started the current turn (`null`: not known yet). */
  trigger: Trigger | null;
  /** Transcribed voice command, shown above the answer (plain text). */
  heard: string | null;
  /** Transcription heard while another kind of turn ran: it belongs to the next turn. */
  pendingHeard: string | null;
  /** Short answer the voiceprint could not check (step 6): shown apart, never a command. */
  unverified: string | null;
  /** Ifa listened for a command and none came (`voice-event` `notHeard`): why, in a few words. */
  voiceHint: string | null;
  /** Screen session of the turn (machine control). */
  screen: ScreenUiState;
  /** Tool call running now (the orb shows a memory lookup as a consultation). */
  runningTool: { callId: string; tool: string } | null;
  /** La bulle peut se masquer (minuteur de 8 s, suspendu au survol). */
  hideArmed: boolean;
  dismissed: boolean;
}

/** Actions locales de l'interface (minuteurs, clics, état du cerveau). */
export type UiAction =
  | { kind: 'ui:brain'; status: BrainStatus }
  | { kind: 'ui:error_expired' }
  | { kind: 'ui:dismiss' }
  | { kind: 'ui:undo_expired'; callId: string }
  | { kind: 'ui:undo_result'; callId: string; ok: boolean }
  | { kind: 'ui:confirm_lost'; requestId: string }
  /** Transcribed voice command (`voice-event` `utterance`), before or just after its turn. */
  | { kind: 'ui:heard'; text: string }
  /** Unverified short answer (`voice-event` `unverifiedAnswer`): shown, never run. */
  | { kind: 'ui:unverified'; text: string }
  /** Nothing heard (`voice-event` `notHeard`): the hint, shown alone. */
  | { kind: 'ui:voice_hint'; text: string };

export type AgentInput = AgentEventMessage | UiAction;

const emptyTurn = {
  turnId: null,
  phase: 'idle',
  text: '',
  answerHidden: false,
  route: null,
  confirm: null,
  suspicious: false,
  notices: [],
  undo: null,
  undoResult: null,
  confirmLost: false,
  error: null,
  trigger: null,
  heard: null,
  pendingHeard: null,
  unverified: null,
  voiceHint: null,
  screen: initialScreen,
  runningTool: null,
  hideArmed: false,
  dismissed: false,
} as const satisfies Omit<AgentUiState, 'brain'>;

export const initialAgentUi: AgentUiState = { brain: null, ...emptyTurn, notices: [] };

/**
 * Valide un événement relayé par le cœur. L'identifiant du tour est requis ; l'action protégée
 * (réservée au cœur) n'est jamais gardée. Charge invalide : `null`.
 */
export function parseAgentEvent(payload: unknown): AgentEventMessage | null {
  if (!payload || typeof payload !== 'object') return null;
  const turnId = (payload as { turnId?: unknown }).turnId;
  if (typeof turnId !== 'string' || turnId.length === 0) return null;
  const parsed = agentEventSchema.safeParse(payload);
  if (!parsed.success) return null;
  const ev = { ...parsed.data, turnId } as AgentEventMessage;
  if (ev.kind === 'confirm') delete ev.action;
  return ev;
}

/** Erreur du cœur à `agent_confirm` quand l'approbation arrive trop tôt (carte gardée). */
export const CONFIRM_TOO_FAST_ERROR = 'réponse trop rapide';

/**
 * Issue d'`agent_confirm` : `sent` (le cerveau l'a reçue) ; `too_fast` (le cœur refuse une
 * approbation trop rapide, la carte reste et peut être recliquée) ; `lost` dans tous les autres
 * cas (demande inconnue, expirée, déjà close, cerveau injoignable) : la carte est retirée.
 */
export function confirmReply(result: { ok: boolean } | { error: unknown }): 'sent' | 'too_fast' | 'input_busy' | 'lost' {
  if ('ok' in result) return result.ok ? 'sent' : 'lost';
  if (result.error === CONFIRM_INPUT_BUSY_ERROR) return 'input_busy';
  return result.error === CONFIRM_TOO_FAST_ERROR ? 'too_fast' : 'lost';
}

function onUi(state: AgentUiState, a: UiAction): AgentUiState {
  switch (a.kind) {
    case 'ui:brain': {
      if (a.status.kind === 'ready') return { ...state, brain: a.status.kind };
      // Cerveau arrêté ou relancé : le tour en cours, sa confirmation et les annulations
      // proposées (gardées en mémoire par le cerveau) sont perdus.
      const s = { ...state, brain: a.status.kind, undo: null };
      if (!turnRunning(state) && state.confirm === null) return s;
      return {
        ...s,
        phase: 'error',
        confirm: null,
        error: { code: 'interrupted', message: fr.bubble.interrupted },
        hideArmed: true,
      };
    }
    case 'ui:confirm_lost':
      if (state.confirm?.requestId !== a.requestId) return state;
      return { ...state, confirm: null, confirmLost: true, phase: turnRunning(state) ? 'thinking' : state.phase };
    case 'ui:error_expired':
      return state.phase === 'error' ? { ...state, phase: 'idle' } : state;
    case 'ui:dismiss':
      return { ...state, dismissed: true };
    case 'ui:heard':
      if (turnRunning(state)) {
        // This command's turn has already started (its event arrived before the transcription).
        if (state.trigger === 'voice' && state.heard === null && state.text === '') return { ...state, heard: a.text };
        // Another turn (typed, or an earlier voice command) is running: the text waits for the next turn.
        return { ...state, pendingHeard: a.text };
      }
      // Otherwise the bubble starts over and waits for the turn; with no follow-up it hides itself.
      return { ...state, ...emptyTurn, notices: [], heard: a.text, hideArmed: true };
    case 'ui:unverified':
      if (turnRunning(state)) return { ...state, unverified: a.text };
      return { ...state, ...emptyTurn, notices: [], unverified: a.text, hideArmed: true };
    case 'ui:voice_hint':
      // A running turn keeps its bubble: the orb's notice is enough then.
      if (turnRunning(state) || state.confirm !== null) return state;
      return { ...state, ...emptyTurn, notices: [], voiceHint: a.text, hideArmed: true };
    case 'ui:undo_expired':
      return state.undo?.callId === a.callId ? { ...state, undo: null } : state;
    case 'ui:undo_result':
      return state.undo?.callId === a.callId
        ? { ...state, undo: null, undoResult: a.ok ? 'restored' : 'failed' }
        : state;
  }
}

/** État suivant après un événement de l'agent ou une action de l'interface. Pure. */
export function reduceAgent(state: AgentUiState, input: AgentInput): AgentUiState {
  if (input.kind.startsWith('ui:')) return onUi(state, input as UiAction);
  const ev = input as AgentEventMessage;
  // Un autre tour commence : on repart de zéro (le cerveau ne mêle jamais deux tours).
  // The transcription heard just before (no turn shown, or held while another turn ran) belongs
  // to this turn.
  const s: AgentUiState =
    ev.turnId === state.turnId
      ? state
      : {
          ...state,
          ...emptyTurn,
          notices: [],
          turnId: ev.turnId,
          heard: state.pendingHeard ?? (state.turnId === null ? state.heard : null),
        };
  switch (ev.kind) {
    case 'state': {
      // A transcription never belongs to a typed or shortcut turn.
      const t = ev.trigger ? { ...s, trigger: ev.trigger, heard: ev.trigger === 'voice' ? s.heard : null } : s;
      if (ev.state === 'done') return { ...t, phase: 'done' };
      return { ...t, phase: t.confirm ? 'confirming' : ev.state };
    }
    case 'route':
      return { ...s, route: { role: ev.role, provider: ev.provider, model: ev.model, online: ev.online } };
    case 'text':
      return { ...s, text: s.text + ev.delta };
    case 'confirm': {
      // Une seule carte à la fois : une nouvelle demande remplace la précédente (le cerveau
      // n'en pose qu'une par tour ; l'ancienne, si elle restait ouverte, expire côté cerveau
      // et vaut refus).
      return {
        ...s,
        phase: 'confirming',
        hideArmed: false,
        dismissed: false,
        confirm: {
          requestId: ev.requestId,
          tool: ev.tool,
          summary: ev.summary,
          risk: ev.risk,
          untrusted: ev.untrusted,
          expiresAt: ev.expiresAt,
          ...(ev.place ? { place: ev.place } : {}),
          ...(ev.typed ? { typed: ev.typed } : {}),
          ...(ev.recipients !== undefined ? { recipients: ev.recipients } : {}),
          ...(ev.subject != null ? { subject: ev.subject } : {}),
          ...(ev.voice === true ? { voice: true } : {}),
        },
        screen: reduceScreen(s.screen, ev),
      };
    }
    case 'confirm_closed': {
      const t = { ...s, screen: reduceScreen(s.screen, ev) };
      if (s.confirm?.requestId !== ev.requestId) return t;
      const finished = s.phase === 'done' || s.phase === 'error';
      return { ...t, confirm: null, phase: finished ? s.phase : 'thinking', hideArmed: finished };
    }
    case 'warning':
      if (ev.code === 'suspicious_content') return { ...s, suspicious: true };
      return s.notices.includes(ev.code) ? s : { ...s, notices: [...s.notices, ev.code] };
    case 'tool': {
      const t =
        ev.status === 'running'
          ? { ...s, runningTool: { callId: ev.callId, tool: ev.tool } }
          : s.runningTool?.callId === ev.callId
            ? { ...s, runningTool: null }
            : s;
      if (ev.status === 'ok' && ev.undoable) return { ...t, undo: { callId: ev.callId, tool: ev.tool }, undoResult: null };
      return t;
    }
    case 'done':
      return {
        ...s,
        runningTool: null,
        screen: endScreen(s.screen, ev.turnId),
        phase: 'done',
        text: ev.show ? ev.text : '',
        answerHidden: !ev.show,
        hideArmed: s.confirm === null,
      };
    case 'error':
      // Annulé (nouvelle demande, « Arrêter ») : rien à signaler.
      if (ev.code === 'cancelled')
        return { ...s, runningTool: null, screen: endScreen(s.screen, ev.turnId), phase: 'idle', confirm: null, hideArmed: true };
      return {
        ...s,
        runningTool: null,
        screen: endScreen(s.screen, ev.turnId),
        phase: 'error',
        confirm: null,
        error: { code: ev.code, message: ev.message },
        hideArmed: true,
      };
    case 'screen':
    case 'confirm_preview':
    case 'fill_request':
    case 'fill_closed':
    case 'grant_request':
    case 'grant_closed':
    case 'screen_input':
      return { ...s, screen: reduceScreen(s.screen, ev) };
  }
}

/** The turn is over: so is its screen session (the core closes any code request itself). */
const endScreen = (screen: ScreenUiState, turnId: string): ScreenUiState =>
  reduceScreen(screen, { kind: 'screen', state: 'ended', turnId });

/** Vrai tant que la bulle a quelque chose à montrer. */
export function bubbleVisible(s: AgentUiState): boolean {
  if (s.dismissed) return false;
  if (s.heard !== null || s.unverified !== null || s.voiceHint !== null) return true;
  if (s.turnId === null) return false;
  return (
    s.confirm !== null ||
    s.text.length > 0 ||
    s.error !== null ||
    s.suspicious ||
    s.notices.length > 0 ||
    s.undo !== null ||
    s.undoResult !== null ||
    s.confirmLost ||
    s.screen.session !== 'off' ||
    s.screen.fill !== null ||
    s.screen.grant !== null ||
    // Les données quittent la machine : l'utilisateur le voit dès le routage.
    (s.route?.online === true && !s.answerHidden)
  );
}

/** Tour en cours (bouton « Arrêter »). */
export const turnRunning = (s: AgentUiState): boolean =>
  s.phase === 'routing' || s.phase === 'thinking' || s.phase === 'acting' || s.phase === 'confirming';

/**
 * Armement des boutons d'une carte de confirmation, contre l'approbation accidentelle (carte
 * apparue sous le curseur, double clic) : il faut au moins `CONFIRM_ARM_MS` depuis l'affichage
 * ou le dernier changement de géométrie, et un mouvement du pointeur sur la carte depuis.
 */
export interface ConfirmArming {
  /** Affichage, ou dernier changement de géométrie (ms). */
  resetAt: number;
  /** Dernier passage du pointeur sur la carte depuis `resetAt` ; `null` : pas encore, ou sorti. */
  pointerAt: number | null;
}

export const armingReset = (now: number): ConfirmArming => ({ resetAt: now, pointerAt: null });

export const armingPointer = (a: ConfirmArming, now: number): ConfirmArming =>
  a.pointerAt !== null && a.pointerAt >= a.resetAt ? a : { ...a, pointerAt: now };

export const armingLeave = (a: ConfirmArming): ConfirmArming => (a.pointerAt === null ? a : { ...a, pointerAt: null });

export const confirmArmed = (a: ConfirmArming, now: number): boolean =>
  a.pointerAt !== null && a.pointerAt >= a.resetAt && now - a.resetAt >= CONFIRM_ARM_MS;

interface Timers {
  set: (fn: () => void, ms: number) => number;
  clear: (id: number) => void;
}

const defaultTimers: Timers = {
  set: (fn, ms) => window.setTimeout(fn, ms),
  clear: (id) => window.clearTimeout(id),
};

/**
 * En phase `error`, envoie `ui:error_expired` après `ERROR_ORB_MS` (l'orbe repasse au repos).
 * Rend la fonction d'annulation.
 */
export function scheduleErrorExpiry(phase: AgentPhase, dispatch: (a: UiAction) => void, timers: Timers = defaultTimers): () => void {
  if (phase !== 'error') return () => undefined;
  const id = timers.set(() => dispatch({ kind: 'ui:error_expired' }), ERROR_ORB_MS);
  return () => timers.clear(id);
}
