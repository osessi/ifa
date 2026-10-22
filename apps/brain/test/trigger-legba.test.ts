import { afterEach, describe, expect, it } from 'vitest';
import { z } from 'zod';
import type { AgentEventMessage } from '@ifa/protocol';
import type { Trigger } from '../src/agent/conversation.js';
import { ownerAbsent } from '../src/legba/gate.js';
import { screenDecision } from '../src/legba/screen.js';
import { applyPreset } from '../src/models/roles.js';
import type { ChatMessage } from '../src/models/types.js';
import type { AnyToolSpec } from '../src/tools/registry.js';
import { FakeModel, callTools, say, type RecordedRequest } from './fakes/fakeModel.js';
import { agentHarness, type Harness, type HarnessOptions } from './fakes/agentHarness.js';
import { useTempDir } from './helpers.js';

const tmp = useTempDir();
const opened: Harness[] = [];
afterEach(() => {
  for (const h of opened.splice(0)) h.db.close();
});

const ECO = applyPreset('economique');
const GENERAL = `deepseek/${ECO.general!.model}`;

const ran: string[] = [];
const seenOwnerText: (string | undefined)[] = [];
const writer = (name: string): AnyToolSpec =>
  ({
    name,
    description: 'Écrit une note.',
    risk: 'local_write',
    sideEffects: true,
    output: 'trusted',
    input: z.object({ text: z.string() }),
    summarize: () => 'Écrire une note',
    run: async (_i: unknown, ctx: { ownerText?: string }) => {
      ran.push(name);
      seenOwnerText.push(ctx.ownerText);
      return { ok: true };
    },
  }) as AnyToolSpec;

function setup(cloud: FakeModel, over: Partial<Omit<HarnessOptions, 'dir'>> = {}): Harness {
  const h = agentHarness({
    dir: tmp(),
    keys: { deepseek: 'cle-test' },
    cloud: { [GENERAL]: cloud },
    local: new FakeModel([], { kind: 'local' }),
    classify: 'general',
    extraTools: [writer('note_write')],
    onConfirm: () => ({ approved: true }),
    ...over,
    settings: { 'models.roles': ECO, ...over.settings },
  });
  opened.push(h);
  return h;
}

const toolResults = (req: RecordedRequest) =>
  req.messages
    .filter((m): m is Extract<ChatMessage, { role: 'tool' }> => m.role === 'tool')
    .map((m) => JSON.parse(m.content) as Record<string, unknown>);
const confirms = (h: Harness) => h.events.filter((e): e is Extract<AgentEventMessage, { kind: 'confirm' }> => e.kind === 'confirm');

const ARGS: Record<string, unknown> = {
  note_write: { text: 'x' },
  automation_create: { title: 'x', times: ['18:00'], repeat: { freq: 'daily', interval: 1 } },
};

async function runWith(tool: string, trigger: Trigger) {
  ran.length = 0;
  const cloud = new FakeModel([callTools({ name: tool, args: ARGS[tool] }), say('Fait.')]);
  const h = setup(cloud);
  await h.run('note ça', { trigger });
  return { h, result: toolResults(cloud.requests[1]!)[0]! };
}

describe('Legba for tap, hotkey and event triggers', () => {
  it('tap_turn_shows_cards', async () => {
    for (const trigger of ['tap', 'hotkey'] as const) {
      const { h, result } = await runWith('note_write', trigger);
      expect(confirms(h)).toHaveLength(1);
      expect(result.error).toBeUndefined();
      expect(ran).toEqual(['note_write']);
    }
  });

  it('event_and_schedule_are_owner_absent_triggers', () => {
    for (const t of ['schedule', 'event'] as const) expect(ownerAbsent(t)).toBe(true);
    for (const t of ['text', 'voice', 'shortcut', 'tap', 'hotkey'] as const) expect(ownerAbsent(t)).toBe(false);
  });

  it('event_turn_is_owner_absent', async () => {
    for (const trigger of ['event', 'schedule'] as const) {
      const { h, result } = await runWith('note_write', trigger);
      expect(confirms(h)).toHaveLength(0);
      expect(result.error).toBe('owner_absent');
      expect(ran).toEqual([]);
    }
  });

  it('tap_first_screen_action_confirmed', () => {
    for (const trigger of ['tap', 'hotkey', 'event'] as const) {
      expect(screenDecision('navigate', { trigger, firstAction: true })).toBe('confirm');
      expect(screenDecision('navigate', { trigger, firstAction: false })).toBe('allow');
    }
    expect(screenDecision('navigate', { trigger: 'text', firstAction: true })).toBe('allow');
  });

  it('owner_only_tool_refused_from_tap_hotkey_event', async () => {
    for (const trigger of ['tap', 'hotkey', 'event', 'schedule'] as const) {
      const { h, result } = await runWith('automation_create', trigger);
      expect(result.error, trigger).toBe('owner_only');
      expect(confirms(h)).toHaveLength(0);
      expect(ran).toEqual([]);
    }
    // Asked in words: it reaches the click card (no automation service in this harness, so the run itself fails).
    const { h, result } = await runWith('automation_create', 'text');
    expect(result.error).not.toBe('owner_only');
    expect(confirms(h)).toHaveLength(1);
  });

  it('only_words_carry_owner_text', async () => {
    seenOwnerText.length = 0;
    for (const trigger of ['tap', 'hotkey', 'text', 'voice', 'shortcut'] as const) await runWith('note_write', trigger);
    // A tap or hotkey replays a stored instruction: never the owner's own words of this turn.
    expect(seenOwnerText).toEqual([undefined, undefined, 'note ça', 'note ça', 'note ça']);
  });
});
