import { describe, expect, it, vi } from 'vitest';
import type { AgentEventMessage } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { orbStateFromAgent } from '../orb/orbState';
import {
  CONFIRM_ARM_MS,
  ERROR_ORB_MS,
  armingLeave,
  armingPointer,
  armingReset,
  CONFIRM_TOO_FAST_ERROR,
  bubbleVisible,
  confirmArmed,
  confirmReply,
  scheduleErrorExpiry,
  initialAgentUi,
  parseAgentEvent,
  reduceAgent,
  type AgentInput,
  type AgentUiState,
} from './agentStore';

const T = 't1';
const ready: AgentInput = { kind: 'ui:brain', status: { kind: 'ready' } };

function run(inputs: AgentInput[], from: AgentUiState = initialAgentUi): AgentUiState {
  return inputs.reduce(reduceAgent, from);
}

const confirm: AgentEventMessage = {
  kind: 'confirm',
  turnId: T,
  requestId: 'r1',
  tool: 'files_trash',
  summary: 'Mettre « test.txt » à la corbeille',
  risk: 'local_write',
  untrusted: true,
  expiresAt: 1_000_000,
};

describe('reduceAgent', () => {
  it('follows a full turn with a confirmation', () => {
    const steps: AgentInput[] = [
      ready,
      { kind: 'state', turnId: T, state: 'routing' },
      { kind: 'route', turnId: T, role: 'general', provider: 'deepseek', model: 'm', online: true, reason: 'classified' },
      { kind: 'state', turnId: T, state: 'thinking' },
      { kind: 'tool', turnId: T, callId: 'c1', tool: 'files_search', status: 'running', undoable: false },
      { kind: 'tool', turnId: T, callId: 'c1', tool: 'files_search', status: 'ok', undoable: false },
      confirm,
    ];
    let s = run(steps);
    expect(s.turnId).toBe(T);
    expect(s.phase).toBe('confirming');
    expect(s.route).toEqual({ role: 'general', provider: 'deepseek', model: 'm', online: true });
    expect(s.confirm).toEqual({
      requestId: 'r1',
      tool: 'files_trash',
      summary: 'Mettre « test.txt » à la corbeille',
      risk: 'local_write',
      untrusted: true,
      expiresAt: 1_000_000,
    });
    expect(s.hideArmed).toBe(false);
    expect(bubbleVisible(s)).toBe(true);

    s = run(
      [
        { kind: 'confirm_closed', turnId: T, requestId: 'r1', outcome: 'approved' },
        { kind: 'state', turnId: T, state: 'acting' },
        { kind: 'tool', turnId: T, callId: 'c2', tool: 'files_trash', status: 'ok', undoable: true },
        { kind: 'text', turnId: T, delta: 'C’est fait' },
        { kind: 'text', turnId: T, delta: '.' },
        { kind: 'state', turnId: T, state: 'done' },
        { kind: 'done', turnId: T, text: 'C’est fait.', conversationId: 'c', show: true, speak: true },
      ],
      s,
    );
    expect(s.confirm).toBeNull();
    expect(s.phase).toBe('done');
    expect(s.text).toBe('C’est fait.');
    expect(s.undo).toEqual({ callId: 'c2', tool: 'files_trash' });
    expect(s.hideArmed).toBe(true);
  });

  it('confirm_closed removes only the matching card', () => {
    let s = run([ready, { kind: 'state', turnId: T, state: 'thinking' }, confirm]);
    s = reduceAgent(s, { kind: 'confirm_closed', turnId: T, requestId: 'other', outcome: 'refused' });
    expect(s.confirm?.requestId).toBe('r1');
    s = reduceAgent(s, { kind: 'confirm_closed', turnId: T, requestId: 'r1', outcome: 'timeout' });
    expect(s.confirm).toBeNull();
    expect(s.phase).toBe('thinking');
  });

  it('done arms the hide timer unless a card is open', () => {
    const done: AgentEventMessage = { kind: 'done', turnId: T, text: 'ok', conversationId: 'c', show: true, speak: false };
    expect(run([ready, { kind: 'state', turnId: T, state: 'thinking' }, done]).hideArmed).toBe(true);
    const withCard = run([ready, { kind: 'state', turnId: T, state: 'thinking' }, confirm, done]);
    expect(withCard.hideArmed).toBe(false);
    // La carte fermée après la fin du tour : le minuteur repart.
    expect(reduceAgent(withCard, { kind: 'confirm_closed', turnId: T, requestId: 'r1', outcome: 'refused' }).hideArmed).toBe(true);
  });

  it('shows the final answer only when done.show', () => {
    const s = run([
      ready,
      { kind: 'state', turnId: T, state: 'thinking' },
      { kind: 'text', turnId: T, delta: 'Bonjour' },
      { kind: 'done', turnId: T, text: 'Bonjour', conversationId: 'c', show: false, speak: true },
    ]);
    expect(s.text).toBe('');
    expect(s.answerHidden).toBe(true);
    expect(bubbleVisible(s)).toBe(false);
  });

  it('a new turn resets the previous one', () => {
    const s = run([
      ready,
      { kind: 'state', turnId: T, state: 'thinking' },
      { kind: 'text', turnId: T, delta: 'ancien' },
      { kind: 'warning', turnId: T, code: 'suspicious_content', detail: 'x' },
      { kind: 'state', turnId: 't2', state: 'routing' },
    ]);
    expect(s.turnId).toBe('t2');
    expect(s.text).toBe('');
    expect(s.suspicious).toBe(false);
    expect(s.phase).toBe('routing');
  });

  it('records warnings, errors and the cancelled case', () => {
    let s = run([
      ready,
      { kind: 'state', turnId: T, state: 'thinking' },
      { kind: 'warning', turnId: T, code: 'suspicious_content', detail: 'x' },
      { kind: 'warning', turnId: T, code: 'fallback_local', detail: 'y' },
    ]);
    expect(s.suspicious).toBe(true);
    expect(s.notices).toEqual(['fallback_local']);
    const failed = reduceAgent(s, { kind: 'error', turnId: T, code: 'no_model', message: 'Aucun modèle disponible.' });
    expect(failed.phase).toBe('error');
    expect(failed.error).toEqual({ code: 'no_model', message: 'Aucun modèle disponible.' });
    expect(failed.hideArmed).toBe(true);
    // L'orbe sort de l'état d'erreur ; le message reste dans la bulle.
    const expired = reduceAgent(failed, { kind: 'ui:error_expired' });
    expect(expired.phase).toBe('idle');
    expect(expired.error).not.toBeNull();
    s = reduceAgent(s, { kind: 'error', turnId: T, code: 'cancelled', message: 'Annulé.' });
    expect(s.phase).toBe('idle');
    expect(s.error).toBeNull();
  });

  it('undo offer expires, and its result is kept', () => {
    let s = run([
      ready,
      { kind: 'state', turnId: T, state: 'acting' },
      { kind: 'tool', turnId: T, callId: 'c1', tool: 'files_move', status: 'ok', undoable: true },
    ]);
    expect(reduceAgent(s, { kind: 'ui:undo_expired', callId: 'other' }).undo).not.toBeNull();
    expect(reduceAgent(s, { kind: 'ui:undo_expired', callId: 'c1' }).undo).toBeNull();
    s = reduceAgent(s, { kind: 'ui:undo_result', callId: 'c1', ok: true });
    expect(s.undo).toBeNull();
    expect(s.undoResult).toBe('restored');
    // Un outil réussi non annulable ou en échec ne propose rien.
    const failed = run([ready, { kind: 'tool', turnId: T, callId: 'c3', tool: 'files_trash', status: 'error', undoable: true }]);
    expect(failed.undo).toBeNull();
  });

  it('dismiss hides the bubble until the next turn', () => {
    let s = run([ready, { kind: 'state', turnId: T, state: 'thinking' }, { kind: 'text', turnId: T, delta: 'x' }]);
    expect(bubbleVisible(s)).toBe(true);
    s = reduceAgent(s, { kind: 'ui:dismiss' });
    expect(bubbleVisible(s)).toBe(false);
    s = reduceAgent(s, { kind: 'state', turnId: 't2', state: 'routing' });
    expect(s.dismissed).toBe(false);
  });

  it('an online route alone shows the bubble', () => {
    const s = run([
      ready,
      { kind: 'state', turnId: T, state: 'routing' },
      { kind: 'route', turnId: T, role: 'general', provider: 'deepseek', model: 'm', online: true, reason: 'classified' },
    ]);
    expect(bubbleVisible(s)).toBe(true);
    const local = run([
      ready,
      { kind: 'state', turnId: T, state: 'routing' },
      { kind: 'route', turnId: T, role: 'local_simple', provider: 'local', model: 'm', online: false, reason: 'classified' },
    ]);
    expect(bubbleVisible(local)).toBe(false);
  });
});

describe('brain restart', () => {
  const restarting: AgentInput = { kind: 'ui:brain', status: { kind: 'restarting', attempt: 1, delayMs: 500 } };

  it('ends the running turn and drops its card', () => {
    const s = run([ready, { kind: 'state', turnId: T, state: 'thinking' }, confirm, restarting]);
    expect(s.brain).toBe('restarting');
    expect(s.phase).toBe('error');
    expect(s.confirm).toBeNull();
    expect(s.error).toEqual({ code: 'interrupted', message: fr.bubble.interrupted });
    expect(s.hideArmed).toBe(true);
    expect(bubbleVisible(s)).toBe(true);
    // Le cerveau revenu, l'orbe ne reste pas bloquée sur « réfléchit ».
    expect(orbStateFromAgent(reduceAgent(s, ready), 'thinking')).toBe('error');
    // Le tour suivant repart de zéro.
    const next = run([ready, { kind: 'state', turnId: 't2', state: 'routing' }], s);
    expect(next).toMatchObject({ turnId: 't2', phase: 'routing', error: null });
  });

  it('forgets undo offers but leaves a finished turn alone', () => {
    const done = run([
      ready,
      { kind: 'tool', turnId: T, callId: 'c1', tool: 'files_trash', status: 'ok', undoable: true },
      { kind: 'done', turnId: T, text: 'Fait.', conversationId: 'c', show: true, speak: false },
    ]);
    expect(done.undo).not.toBeNull();
    const s = reduceAgent(done, { kind: 'ui:brain', status: { kind: 'failed', message: 'x' } });
    expect(s).toMatchObject({ phase: 'done', text: 'Fait.', undo: null, error: null, brain: 'failed' });
  });
});

describe('confirm reply', () => {
  it('classifies the core and brain answers', () => {
    expect(confirmReply({ ok: true })).toBe('sent');
    expect(confirmReply({ ok: false })).toBe('lost');
    expect(confirmReply({ error: CONFIRM_TOO_FAST_ERROR })).toBe('too_fast');
    expect(confirmReply({ error: 'demande expirée' })).toBe('lost');
    expect(confirmReply({ error: 'demande inconnue' })).toBe('lost');
    expect(confirmReply({ error: new Error('cerveau injoignable') })).toBe('lost');
  });

  it('a lost answer drops the card with its message', () => {
    const s = run([ready, { kind: 'state', turnId: T, state: 'thinking' }, confirm]);
    expect(reduceAgent(s, { kind: 'ui:confirm_lost', requestId: 'autre' })).toBe(s);
    const lost = reduceAgent(s, { kind: 'ui:confirm_lost', requestId: 'r1' });
    expect(lost).toMatchObject({ confirm: null, confirmLost: true, phase: 'thinking' });
    expect(bubbleVisible(lost)).toBe(true);
  });

  it('too fast says to retry, never that the request expired', () => {
    expect(fr.bubble.confirm.tooFast).toBe('Trop rapide, réessayez.');
    expect(fr.bubble.confirm.tooFast).not.toMatch(/expir/);
  });
});

describe('parseAgentEvent', () => {
  it('keeps the turn id and drops malformed payloads', () => {
    expect(parseAgentEvent({ kind: 'text', turnId: 't', delta: 'a' })).toEqual({ kind: 'text', turnId: 't', delta: 'a' });
    expect(parseAgentEvent({ kind: 'text', delta: 'a' })).toBeNull();
    expect(parseAgentEvent({ kind: 'nope', turnId: 't' })).toBeNull();
    expect(parseAgentEvent('x')).toBeNull();
    // L'action protégée n'atteint jamais l'interface ; si elle passait, elle serait retirée.
    const parsed = parseAgentEvent({ ...confirm, action: { tool: 'x', params: {} } });
    expect(parsed && 'action' in parsed).toBe(false);
  });

  it('parses the core code request and its close (credentials.rs shape)', () => {
    // Exactly what `fill_from_user` sends: the session's turn on both events.
    const request = { kind: 'fill_request', turnId: 't1', requestId: 'f1', prompt: 'Code reçu par SMS ?', app: 'Éditeur', host: null, visible: true };
    const closed = { kind: 'fill_closed', turnId: 't1', requestId: 'f1' };
    expect(parseAgentEvent(request)).toEqual(request);
    expect(parseAgentEvent(closed)).toEqual(closed);
    // Without the turn (the old core shape) the bubble never saw the request.
    const { turnId: _, ...noTurn } = request;
    expect(parseAgentEvent(noTurn)).toBeNull();
  });
});

describe('second confirmation', () => {
  it('replaces the first card', () => {
    const s = run([ready, { kind: 'state', turnId: T, state: 'thinking' }, confirm, { ...confirm, requestId: 'r2', summary: 'autre' }]);
    expect(s.confirm?.requestId).toBe('r2');
    expect(s.confirm?.summary).toBe('autre');
    // La fermeture de l'ancienne ne retire pas la nouvelle.
    expect(reduceAgent(s, { kind: 'confirm_closed', turnId: T, requestId: 'r1', outcome: 'timeout' }).confirm?.requestId).toBe('r2');
  });
});

describe('confirm arming', () => {
  it('needs the delay and a pointer move after display', () => {
    let a = armingReset(1000);
    expect(confirmArmed(a, 1000 + CONFIRM_ARM_MS)).toBe(false);
    a = armingPointer(a, 1100);
    expect(confirmArmed(a, 1000 + CONFIRM_ARM_MS - 1)).toBe(false);
    expect(confirmArmed(a, 1000 + CONFIRM_ARM_MS)).toBe(true);
  });

  it('a pointer leave disarms, a geometry change restarts everything', () => {
    let a = armingPointer(armingReset(0), 10);
    expect(confirmArmed(armingLeave(a), 5000)).toBe(false);
    a = armingReset(5000);
    expect(confirmArmed(a, 5000 + CONFIRM_ARM_MS)).toBe(false);
    a = armingPointer(a, 5001);
    expect(confirmArmed(a, 5000 + CONFIRM_ARM_MS - 1)).toBe(false);
    expect(confirmArmed(a, 5000 + CONFIRM_ARM_MS)).toBe(true);
    // Un pointeur vu avant la remise à zéro ne compte pas.
    expect(confirmArmed({ resetAt: 9000, pointerAt: 8000 }, 20000)).toBe(false);
  });
});

describe('scheduleErrorExpiry', () => {
  it('puts the orb back to sleep 4 s after an error', () => {
    vi.useFakeTimers();
    try {
      let s = run([ready, { kind: 'state', turnId: T, state: 'thinking' }, { kind: 'error', turnId: T, code: 'no_model', message: 'm' }]);
      expect(orbStateFromAgent(s, 'thinking')).toBe('error');
      const timers = { set: (fn: () => void, ms: number) => setTimeout(fn, ms) as unknown as number, clear: (id: number) => clearTimeout(id) };
      scheduleErrorExpiry(s.phase, (a) => (s = reduceAgent(s, a)), timers);
      vi.advanceTimersByTime(ERROR_ORB_MS - 1);
      expect(orbStateFromAgent(s, 'error')).toBe('error');
      vi.advanceTimersByTime(1);
      expect(orbStateFromAgent(s, 'error')).toBe('sleeping');
      // Annulé (nouveau tour) : rien n'est envoyé.
      let dispatched = 0;
      const cancel = scheduleErrorExpiry('error', () => dispatched++, timers);
      cancel();
      vi.advanceTimersByTime(ERROR_ORB_MS);
      expect(dispatched).toBe(0);
      expect(scheduleErrorExpiry('thinking', () => dispatched++, timers)).toBeTypeOf('function');
      vi.advanceTimersByTime(ERROR_ORB_MS);
      expect(dispatched).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('voice transcription in the bubble', () => {
  const heard: AgentInput = { kind: 'ui:heard', text: 'quel temps demain ?' };
  const routing: AgentEventMessage = { kind: 'state', turnId: 't2', state: 'routing' };

  it('a command that gave nothing shows its hint alone, cleared by the next command', () => {
    let s = run([ready, { kind: 'ui:voice_hint', text: fr.voice.notHeard.voice }]);
    expect(s.voiceHint).toBe(fr.voice.notHeard.voice);
    expect(bubbleVisible(s)).toBe(true);
    expect(s.hideArmed).toBe(true);
    s = run([heard], s);
    expect(s.voiceHint).toBeNull();
    // A running turn keeps its bubble.
    s = run([routing, { kind: 'ui:voice_hint', text: fr.voice.notHeard.empty }], s);
    expect(s.voiceHint).toBeNull();
  });

  it('shows what was heard, then the agent answer below it', () => {
    let s = run([ready, heard]);
    expect(s.heard).toBe('quel temps demain ?');
    expect(bubbleVisible(s)).toBe(true);
    // With no follow-up (brain away), the bubble hides by itself.
    expect(s.hideArmed).toBe(true);
    s = run([routing, { kind: 'text', turnId: 't2', delta: 'Beau.' }], s);
    expect(s.heard).toBe('quel temps demain ?');
    expect(s.turnId).toBe('t2');
    expect(s.hideArmed).toBe(false);
    s = run([{ kind: 'done', turnId: 't2', text: 'Beau.', conversationId: 'c', show: true, speak: true }], s);
    expect(s).toMatchObject({ heard: 'quel temps demain ?', text: 'Beau.', phase: 'done' });
  });

  it('a heard command replaces a finished turn, and a typed turn shows no transcription', () => {
    const done: AgentEventMessage = { kind: 'done', turnId: T, text: 'Fini.', conversationId: 'c', show: true, speak: false };
    let s = run([ready, { kind: 'state', turnId: T, state: 'routing' }, done, heard]);
    expect(s).toMatchObject({ turnId: null, text: '', heard: 'quel temps demain ?', dismissed: false });
    // A turn without a prior transcription (typed request) shows none.
    s = run([routing, { kind: 'state', turnId: 't3', state: 'routing' }], s);
    expect(s.heard).toBeNull();
  });

  it('a transcription arriving just after its voice turn started is kept', () => {
    const s = run([ready, { ...routing, trigger: 'voice' } as AgentEventMessage, heard]);
    expect(s).toMatchObject({ turnId: 't2', heard: 'quel temps demain ?', phase: 'routing' });
  });

  it('a transcription heard during a typed turn waits for the next turn', () => {
    const typed = { kind: 'state', turnId: 't2', state: 'routing', trigger: 'text' } as AgentEventMessage;
    let s = run([ready, typed, heard]);
    expect(s).toMatchObject({ turnId: 't2', heard: null, pendingHeard: 'quel temps demain ?', phase: 'routing' });
    // The typed turn is cancelled by the voice command, whose turn then shows the transcription.
    s = run([{ kind: 'error', turnId: 't2', code: 'cancelled', message: 'x' }], s);
    expect(s.heard).toBeNull();
    s = run([{ kind: 'state', turnId: 't3', state: 'routing', trigger: 'voice' } as AgentEventMessage], s);
    expect(s).toMatchObject({ turnId: 't3', heard: 'quel temps demain ?', pendingHeard: null });
  });

  it('a running turn of unknown trigger does not take the transcription', () => {
    const s = run([ready, routing, heard]);
    expect(s).toMatchObject({ turnId: 't2', heard: null, pendingHeard: 'quel temps demain ?' });
  });

  it('a typed turn drops a transcription carried over to it', () => {
    let s = run([ready, heard]);
    s = run([{ kind: 'state', turnId: 't4', state: 'routing', trigger: 'text' } as AgentEventMessage], s);
    expect(s.heard).toBeNull();
  });
});

describe('consultation (agumaga)', () => {
  const running = (tool: string, callId = 'm1'): AgentInput => ({
    kind: 'tool',
    turnId: T,
    callId,
    tool,
    status: 'running',
    undoable: false,
  });
  const finished = (tool: string, callId = 'm1'): AgentInput => ({
    kind: 'tool',
    turnId: T,
    callId,
    tool,
    status: 'ok',
    undoable: false,
  });
  const thinking: AgentInput = { kind: 'state', turnId: T, state: 'thinking' };

  it('consulting_while_memory_search_runs', () => {
    let s = run([ready, thinking, running('memory_search')]);
    expect(s.runningTool).toEqual({ callId: 'm1', tool: 'memory_search' });
    expect(orbStateFromAgent(s, 'thinking')).toBe('consulting');
    s = reduceAgent(s, finished('memory_search'));
    expect(s.runningTool).toBeNull();
    expect(orbStateFromAgent(s, 'consulting')).toBe('thinking');
    s = reduceAgent(s, running('memory_search', 'm2'));
    expect(orbStateFromAgent(s, 'thinking')).toBe('consulting');
    s = reduceAgent(s, { kind: 'done', turnId: T, text: 'ok', conversationId: 'c', show: true, speak: false });
    expect(s.runningTool).toBeNull();
    expect(orbStateFromAgent(s, 'consulting')).toBe('sleeping');
  });

  it('another tool is not a consultation, and only its own call clears it', () => {
    let s = run([ready, thinking, running('files_search', 'f1')]);
    expect(orbStateFromAgent(s, 'thinking')).toBe('thinking');
    s = run([ready, thinking, running('memory_search', 'm1'), finished('files_search', 'f1')]);
    expect(orbStateFromAgent(s, 'thinking')).toBe('consulting');
    s = reduceAgent(s, { kind: 'error', turnId: T, code: 'no_model', message: 'boom' });
    expect(s.runningTool).toBeNull();
  });
});
