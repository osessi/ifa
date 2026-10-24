import { describe, expect, it } from 'vitest';
import { CALM, CONSULT_TOOLS, orbStateFromAgent, orbStateFromBrain, parseVitals, vitalsHint } from './orbState';
import { initialAgentUi, type AgentUiState } from '../agent/agentStore';

describe('orbStateFromBrain', () => {
  it('maps starting to offline', () => {
    expect(orbStateFromBrain({ kind: 'starting' }, 'sleeping')).toBe('offline');
  });

  it('maps restarting to offline', () => {
    expect(orbStateFromBrain({ kind: 'restarting', attempt: 1, delayMs: 500 }, 'thinking')).toBe(
      'offline',
    );
  });

  it('maps failed to error', () => {
    expect(orbStateFromBrain({ kind: 'failed', message: 'boom' }, 'sleeping')).toBe('error');
  });

  it('maps ready to sleeping when coming from offline or error', () => {
    expect(orbStateFromBrain({ kind: 'ready' }, 'offline')).toBe('sleeping');
    expect(orbStateFromBrain({ kind: 'ready' }, 'error')).toBe('sleeping');
  });

  it('keeps the current state on ready otherwise', () => {
    expect(orbStateFromBrain({ kind: 'ready' }, 'thinking')).toBe('thinking');
    expect(orbStateFromBrain({ kind: 'ready' }, 'sleeping')).toBe('sleeping');
  });
});


describe('orbStateFromAgent', () => {
  const ui = (patch: Partial<AgentUiState>): AgentUiState => ({ ...initialAgentUi, brain: 'ready', ...patch });

  it('maps each agent phase', () => {
    expect(orbStateFromAgent(ui({ phase: 'routing' }), 'sleeping')).toBe('thinking');
    expect(orbStateFromAgent(ui({ phase: 'thinking' }), 'sleeping')).toBe('thinking');
    expect(orbStateFromAgent(ui({ phase: 'acting' }), 'thinking')).toBe('acting');
    expect(orbStateFromAgent(ui({ phase: 'confirming' }), 'thinking')).toBe('confirming');
    expect(orbStateFromAgent(ui({ phase: 'done' }), 'acting')).toBe('sleeping');
    expect(orbStateFromAgent(ui({ phase: 'error' }), 'thinking')).toBe('error');
    expect(orbStateFromAgent(ui({ phase: 'idle' }), 'error')).toBe('sleeping');
  });

  it('an open confirmation card keeps the orb confirming', () => {
    const card = { requestId: 'r', tool: 't', summary: 's', risk: 'local_write' as const, untrusted: false, expiresAt: 0 };
    expect(orbStateFromAgent(ui({ phase: 'thinking', confirm: card }), 'thinking')).toBe('confirming');
  });

  it('a brain that is not ready wins over the agent', () => {
    expect(orbStateFromAgent(ui({ brain: 'restarting', phase: 'thinking' }), 'thinking')).toBe('offline');
    expect(orbStateFromAgent(ui({ brain: 'starting', phase: 'acting' }), 'acting')).toBe('offline');
    expect(orbStateFromAgent(ui({ brain: 'failed', phase: 'thinking' }), 'thinking')).toBe('error');
    expect(orbStateFromAgent(ui({ brain: null, phase: 'idle' }), 'sleeping')).toBe('offline');
  });

  it('consulting while a memory tool runs, in thinking or acting', () => {
    expect(CONSULT_TOOLS).toContain('memory_search');
    const runningTool = { callId: 'c', tool: 'memory_search' };
    expect(orbStateFromAgent(ui({ phase: 'thinking', runningTool }), 'thinking')).toBe('consulting');
    expect(orbStateFromAgent(ui({ phase: 'acting', runningTool }), 'thinking')).toBe('consulting');
    expect(orbStateFromAgent(ui({ phase: 'acting', runningTool: { callId: 'c', tool: 'files_search' } }), 'thinking')).toBe('acting');
  });

  it('keeps voice states while the agent is idle', () => {
    expect(orbStateFromAgent(ui({ phase: 'idle' }), 'listening')).toBe('listening');
    expect(orbStateFromAgent(ui({ phase: 'idle' }), 'speaking')).toBe('speaking');
  });
});

describe('vitals', () => {
  it('hover_names_the_cause', () => {
    expect(vitalsHint(parseVitals({ mood: 'busy', top: 'Awa Editor', battery: null }))).toBe('Le processeur est très occupé (Awa Editor)');
    expect(vitalsHint(parseVitals({ mood: 'busy' }))).toBe('Le processeur est très occupé');
    expect(vitalsHint(parseVitals({ mood: 'sleepy', battery: 7 }))).toBe('Batterie presque vide (7 %)');
    expect(vitalsHint(parseVitals({ mood: 'hot' }))).toBe('L’ordinateur chauffe');
    expect(vitalsHint(CALM)).toBeNull();
  });

  it('malformed_payload_reads_calm', () => {
    expect(parseVitals(null)).toEqual(CALM);
    expect(parseVitals({ mood: 'angry' })).toEqual(CALM);
    expect(parseVitals({ mood: 'sleepy', battery: 400 }).battery).toBeNull();
    expect(parseVitals({ mood: 'busy', top: 'x'.repeat(300) }).top).toHaveLength(40);
  });
});
