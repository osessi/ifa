import { describe, expect, it } from 'vitest';
import type { AgentEventMessage } from '@ifa/protocol';
import {
  bubbleVisible,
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
});
