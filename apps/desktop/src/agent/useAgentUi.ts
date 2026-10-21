import { useEffect, useReducer, type Dispatch } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type { BrainStatus } from '@ifa/protocol';
import { createStatusSync } from '../orb/statusSync';
import { initialAgentUi, parseAgentEvent, reduceAgent, type AgentInput, type AgentUiState } from './agentStore';

/**
 * État du tour de l'agent pour une fenêtre : événements `agent-event` relayés par le cœur et
 * état du cerveau (`brain-status`). Chaque fenêtre tient son propre état à partir du même flux.
 */
export function useAgentUi(): [AgentUiState, Dispatch<AgentInput>] {
  const [state, dispatch] = useReducer(reduceAgent, initialAgentUi);
  useEffect(() => {
    let active = true;
    const sync = createStatusSync((status) => dispatch({ kind: 'ui:brain', status }));
    const offStatus = listen<BrainStatus>('brain-status', (e) => sync.onEvent(e.payload));
    const offAgent = listen<unknown>('agent-event', (e) => {
      const ev = parseAgentEvent(e.payload);
      if (ev) dispatch(ev);
    });
    void invoke<BrainStatus>('brain_status')
      .then((s) => active && sync.onPoll(s))
      .catch(() => undefined);
    return () => {
      active = false;
      void offStatus.then((f) => f());
      void offAgent.then((f) => f());
    };
  }, []);
  return [state, dispatch];
}
