import { join } from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import type { AgentEventMessage } from '@ifa/protocol';
import type { AskParams } from '../src/agent/service.js';
import { openDatabase, type Db } from '../src/db/open.js';
import { getSetting, setSetting } from '../src/settings/store.js';
import { settingsFromDb } from '../src/tools/registry.js';
import type { CoreClient } from '../src/tools/types.js';
import { IntentBus, defaultTapBindings } from '../src/triggers/bus.js';
import { TRIGGER_RATE_LIMITED_FR } from '../src/triggers/phrases.fr.js';
import { KEY_A, useTempDir } from './helpers.js';

const tmp = useTempDir();
const dbs: Db[] = [];
afterEach(() => {
  for (const d of dbs.splice(0)) d.close();
});

const listen = { kind: 'builtin', id: 'listen' } as const;
const SECRET = 'Lis mes derniers messages';

function setup(settings: Record<string, unknown> = {}) {
  const db = openDatabase(join(tmp(), 'ifa.db'), KEY_A);
  dbs.push(db);
  for (const [k, v] of Object.entries(settings)) setSetting(db, k, v);
  const asks: AskParams[] = [];
  const coreCalls: { method: string; params: unknown }[] = [];
  const events: AgentEventMessage[] = [];
  const dnd: string[] = [];
  let t = 1_000_000;
  const core: CoreClient = {
    request: (async (method: string, params: unknown) => {
      coreCalls.push({ method, params });
      return { ok: true };
    }) as CoreClient['request'],
  };
  const bus = new IntentBus({
    db,
    settings: settingsFromDb(db),
    agent: { ask: (p) => (asks.push(p), { turnId: `turn-${asks.length}` }) },
    core,
    dnd: { toggle: async () => void dnd.push('toggle') },
    emit: (ev) => void events.push(ev),
    now: () => t,
  });
  const audits = () =>
    (db.raw.prepare("SELECT payload_json FROM audit_log WHERE action = 'intent.received' ORDER BY id").all() as { payload_json: string }[]).map(
      (r) => JSON.parse(r.payload_json) as Record<string, unknown>,
    );
  return { db, bus, asks, coreCalls, events, dnd, audits, advance: (ms: number) => (t += ms) };
}

const tapsOn = (bindings: unknown[]) => ({ 'triggers.taps_enabled': true, 'triggers.taps': bindings });
const hotkeys = (bindings: unknown[]) => ({ 'triggers.hotkeys': bindings });

describe('intent bus', () => {
  it('ask_path_unchanged', () => {
    const s = setup();
    expect(s.bus.ask({ text: 'quelle heure ?', trigger: 'text' })).toEqual({ turnId: 'turn-1' });
    expect(s.asks).toEqual([{ text: 'quelle heure ?', trigger: 'text' }]);
    expect(s.audits()).toEqual([expect.objectContaining({ source: 'text', ruleId: null, action: 'ask', outcome: 'ok' })]);
  });

  it('tap_builtin_listen_calls_core', async () => {
    const s = setup(tapsOn([{ id: 'any-2', pattern: { count: 2, side: 'any' }, action: listen }]));
    expect(s.bus.fire({ source: 'tap', ruleId: 'any-2' })).toEqual({ ok: true });
    await Promise.resolve();
    expect(s.coreCalls).toEqual([{ method: 'voice.listen', params: {} }]);
    expect(s.asks).toEqual([]);
    expect(s.audits()[0]).toMatchObject({ source: 'tap', ruleId: 'any-2', action: 'builtin:listen', outcome: 'ok' });
  });

  it('builtins_reach_their_core_request', async () => {
    const actions = ['stop', 'text_input', 'panel_open', 'media_toggle', 'media_next', 'dnd_toggle'] as const;
    const s = setup({ ...hotkeys(actions.map((id, i) => ({ id: `h${i}`, accelerator: `Alt+${i}`, action: { kind: 'builtin', id } }))), 'media.player': 'spotify' });
    for (let i = 0; i < actions.length; i++) expect(s.bus.fire({ source: 'hotkey', ruleId: `h${i}` })).toEqual({ ok: true });
    await Promise.resolve();
    expect(s.coreCalls).toEqual([
      { method: 'voice.stop', params: {} },
      { method: 'ui.ask_open', params: {} },
      { method: 'ui.panel_open', params: {} },
      { method: 'system.media', params: { player: 'spotify', action: 'toggle' } },
      { method: 'system.media', params: { player: 'spotify', action: 'next' } },
    ]);
    expect(s.dnd).toEqual(['toggle']);
  });

  it('panel_open_builtin_calls_core', async () => {
    const s = setup(tapsOn([{ id: 'left-2', pattern: { count: 2, side: 'left' }, action: { kind: 'builtin', id: 'panel_open' } }]));
    s.bus.hardware({ sideAvailable: true, accelerometer: false });
    expect(s.bus.fire({ source: 'tap', ruleId: 'left-2' })).toEqual({ ok: true });
    await Promise.resolve();
    expect(s.coreCalls).toEqual([{ method: 'ui.panel_open', params: {} }]);
  });

  it('default_bindings_with_side', () => {
    const b = defaultTapBindings(true);
    const view = b.map((x) => `${x.pattern.side}x${x.pattern.count}:${x.action.kind === 'builtin' ? x.action.id : ''}`);
    expect(view).toEqual(['rightx2:listen', 'rightx3:stop', 'leftx2:panel_open', 'leftx3:dnd_toggle']);
  });

  it('default_bindings_without_side_fallback', () => {
    const view = defaultTapBindings(false).map((x) => `${x.pattern.side}x${x.pattern.count}:${x.action.kind === 'builtin' ? x.action.id : ''}`);
    expect(view).toEqual(['anyx2:listen', 'anyx3:stop']);
  });

  it('seeded_once_when_taps_first_enabled', () => {
    const s = setup();
    s.bus.hardware({ sideAvailable: true, accelerometer: false });
    setSetting(s.db, 'triggers.taps_enabled', true);
    s.bus.settingChanged('triggers.taps_enabled');
    expect(getSetting(s.db, 'triggers.taps')).toEqual(defaultTapBindings(true));
    // The owner's own bindings are never replaced.
    const mine = [{ id: 'mine', pattern: { count: 4, side: 'any' }, action: listen }];
    setSetting(s.db, 'triggers.taps', mine);
    setSetting(s.db, 'triggers.taps_enabled', false);
    s.bus.settingChanged('triggers.taps_enabled');
    setSetting(s.db, 'triggers.taps_enabled', true);
    s.bus.settingChanged('triggers.taps_enabled');
    expect(getSetting(s.db, 'triggers.taps')).toEqual(mine);
  });

  it('side_change_never_rewrites_bindings', () => {
    const s = setup({ 'triggers.taps_enabled': true });
    s.bus.hardware({ sideAvailable: true, accelerometer: false });
    s.bus.settingChanged('triggers.taps_enabled');
    s.bus.hardware({ sideAvailable: false, accelerometer: false });
    expect(getSetting(s.db, 'triggers.taps')).toEqual(defaultTapBindings(true));
  });

  it('sided_binding_left_out_without_side', () => {
    const s = setup(tapsOn([...defaultTapBindings(true), { id: 'any-4', pattern: { count: 4, side: 'any' }, action: listen }]));
    expect(s.bus.config().taps.bindings.map((b) => b.id)).toEqual(['any-4']);
    expect(s.bus.config().taps.sideAvailable).toBe(false);
    expect(s.bus.fire({ source: 'tap', ruleId: 'right-2' })).toEqual({ ok: false, reason: 'disabled' });
    s.bus.hardware({ sideAvailable: true, accelerometer: false });
    expect(s.bus.config().taps.bindings).toHaveLength(5);
  });

  it('sided_beats_any_same_count', () => {
    // The core takes the first binding matching a pattern: a sided one comes before `any` of the same count.
    const any2 = { id: 'any-2', pattern: { count: 2, side: 'any' }, action: listen };
    const right2 = { id: 'right-2', pattern: { count: 2, side: 'right' }, action: { kind: 'builtin', id: 'stop' } };
    const s = setup(tapsOn([any2, right2]));
    s.bus.hardware({ sideAvailable: true, accelerometer: false });
    expect(s.bus.config().taps.bindings.map((b) => b.id)).toEqual(['right-2', 'any-2']);
  });

  it('one_action_per_pattern_and_invalid_entries_ignored', () => {
    const s = setup(
      tapsOn([
        { id: 'a', pattern: { count: 2, side: 'any' }, action: listen },
        { id: 'b', pattern: { count: 2, side: 'any' }, action: { kind: 'builtin', id: 'stop' } },
        { id: 'c', pattern: { count: 5, side: 'any' }, action: listen },
        'junk',
      ]),
    );
    expect(s.bus.config().taps.bindings.map((b) => b.id)).toEqual(['a']);
    expect(s.bus.fire({ source: 'tap', ruleId: 'b' })).toEqual({ ok: false, reason: 'unknown_rule' });
  });

  it('double_clap_is_its_own_gesture', () => {
    const hello = { id: 'bonjour', pattern: { kind: 'clap', count: 2, side: 'any' }, action: { kind: 'instruction', text: SECRET } };
    const s = setup(tapsOn([{ id: 'any-2', pattern: { count: 2, side: 'any' }, action: listen }, hello]));
    // Stored before claps existed: a knock. Two knocks and two claps are two gestures.
    expect(s.bus.config().taps.bindings.map((b) => [b.id, b.pattern.kind])).toEqual([
      ['any-2', 'knock'],
      ['bonjour', 'clap'],
    ]);
    expect(s.bus.fire({ source: 'tap', ruleId: 'bonjour' })).toEqual({ ok: true });
    expect(s.asks).toEqual([{ text: SECRET, trigger: 'tap' }]);
    expect(JSON.stringify(s.bus.config())).not.toContain(SECRET);
  });

  it('hotkey_instruction_starts_turn_with_trigger_hotkey', () => {
    const s = setup(hotkeys([{ id: 'brief', accelerator: 'Alt+Shift+B', action: { kind: 'instruction', text: SECRET } }]));
    expect(s.bus.fire({ source: 'hotkey', ruleId: 'brief' })).toEqual({ ok: true });
    expect(s.asks).toEqual([{ text: SECRET, trigger: 'hotkey' }]);
    const view = s.bus.config();
    expect(view.hotkeys).toEqual([{ id: 'brief', accelerator: 'Alt+Shift+B', action: { kind: 'instruction' } }]);
    expect(JSON.stringify(view)).not.toContain(SECRET);
  });

  it('unknown_rule_rejected', () => {
    const s = setup(hotkeys([]));
    expect(s.bus.fire({ source: 'hotkey', ruleId: 'nope' })).toEqual({ ok: false, reason: 'unknown_rule' });
    // A tap id is not a hotkey id.
    const t = setup({ ...tapsOn([{ id: 'any-2', pattern: { count: 2, side: 'any' }, action: listen }]) });
    expect(t.bus.fire({ source: 'hotkey', ruleId: 'any-2' })).toEqual({ ok: false, reason: 'unknown_rule' });
    expect(t.audits().at(-1)).toMatchObject({ outcome: 'unknown_rule', action: null });
  });

  it('taps_disabled_rejected', () => {
    const s = setup({ 'triggers.taps': [{ id: 'any-2', pattern: { count: 2, side: 'any' }, action: listen }] });
    expect(s.bus.fire({ source: 'tap', ruleId: 'any-2' })).toEqual({ ok: false, reason: 'disabled' });
    expect(s.bus.config().taps.enabled).toBe(false);
    expect(s.coreCalls).toEqual([]);
  });

  it('rate_limit_per_rule_and_global', () => {
    const many = Array.from({ length: 12 }, (_, i) => ({ id: `h${i}`, accelerator: `Alt+${i}`, action: { kind: 'instruction', text: `fais ${i}` } }));
    const s = setup(hotkeys(many));
    expect(s.bus.fire({ source: 'hotkey', ruleId: 'h0' })).toEqual({ ok: true });
    s.advance(1_000);
    expect(s.bus.fire({ source: 'hotkey', ruleId: 'h0' })).toEqual({ ok: false, reason: 'rate_limited' });
    s.advance(600);
    expect(s.bus.fire({ source: 'hotkey', ruleId: 'h0' })).toEqual({ ok: true });
    // 10 instruction intents per minute overall.
    for (let i = 1; i <= 8; i++) expect(s.bus.fire({ source: 'hotkey', ruleId: `h${i}` })).toEqual({ ok: true });
    expect(s.bus.fire({ source: 'hotkey', ruleId: 'h9' })).toEqual({ ok: false, reason: 'rate_limited' });
    expect(s.bus.fire({ source: 'hotkey', ruleId: 'h10' })).toEqual({ ok: false, reason: 'rate_limited' });
    expect(s.asks).toHaveLength(10);
    // Shown once per minute at most.
    const warned = s.events.filter((e) => e.kind === 'warning');
    expect(warned).toEqual([expect.objectContaining({ kind: 'warning', code: 'trigger_rate_limited', detail: TRIGGER_RATE_LIMITED_FR })]);
    s.advance(61_000);
    expect(s.bus.fire({ source: 'hotkey', ruleId: 'h9' })).toEqual({ ok: true });
  });

  it('audit_never_contains_instruction', () => {
    const s = setup(hotkeys([{ id: 'brief', accelerator: 'Alt+B', action: { kind: 'instruction', text: SECRET } }]));
    s.bus.fire({ source: 'hotkey', ruleId: 'brief' });
    expect(s.audits()).toEqual([expect.objectContaining({ source: 'hotkey', ruleId: 'brief', action: 'instruction', outcome: 'ok' })]);
    const all = (s.db.raw.prepare('SELECT payload_json FROM audit_log').all() as { payload_json: string }[]).map((r) => r.payload_json).join('\n');
    expect(all).not.toContain(SECRET);
  });
});
