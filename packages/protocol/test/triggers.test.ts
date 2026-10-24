import { describe, expect, it } from 'vitest';
import {
  agentEventSchema,
  coreMethods,
  eventConditionSchema,
  automationSchema,
  exactlyOneAutomationTrigger,
  methods,
  notifications,
  tapBindingSchema,
  triggerSchema,
  triggersConfigCoreSchema,
  triggersConfigSchema,
} from '../src/index';

const listen = { kind: 'builtin', id: 'listen' } as const;
const tap = (id: string, count: number, side: string) => ({
  id,
  pattern: { count, side },
  action: listen,
});
const config = (bindings: unknown[], hotkeys: unknown[] = []) => ({
  taps: { enabled: true, sensitivity: 0.5, sideAvailable: false, bindings },
  hotkeys,
});

describe('triggers', () => {
  it('trigger_values_extended', () => {
    for (const t of ['text', 'voice', 'shortcut', 'schedule', 'tap', 'hotkey', 'event']) {
      expect(triggerSchema.safeParse(t).success).toBe(true);
    }
    expect(triggerSchema.safeParse('mail').success).toBe(false);
    expect(
      agentEventSchema.safeParse({
        kind: 'state',
        state: 'routing',
        trigger: 'tap',
      }).success,
    ).toBe(true);
    // The core still starts only text, voice and shortcut turns; the brain's bus sets the others.
    expect(methods['agent.ask'].params.safeParse({ text: 'a', trigger: 'tap' }).success).toBe(false);
    expect(methods['agent.ask'].params.safeParse({ text: 'a', trigger: 'shortcut' }).success).toBe(true);
  });

  it('tap_binding_bounds', () => {
    expect(tapBindingSchema.safeParse(tap('a', 2, 'right')).success).toBe(true);
    expect(tapBindingSchema.safeParse(tap('a', 4, 'left')).success).toBe(true);
    expect(tapBindingSchema.safeParse(tap('a', 1, 'right')).success).toBe(false);
    expect(tapBindingSchema.safeParse(tap('a', 5, 'right')).success).toBe(false);
    expect(tapBindingSchema.safeParse(tap('A b', 2, 'right')).success).toBe(false);
    const eight = Array.from({ length: 8 }, (_, i) => tap(`t${i}`, 2, 'any'));
    expect(triggersConfigSchema.safeParse(config(eight)).success).toBe(true);
    expect(triggersConfigSchema.safeParse(config([...eight, tap('t8', 2, 'any')])).success).toBe(false);
    expect(
      triggersConfigSchema.safeParse({
        ...config([]),
        taps: { ...config([]).taps, sensitivity: 1.5 },
      }).success,
    ).toBe(false);
  });

  it('clap_kind_defaults_to_knock_and_comes_in_twos', () => {
    expect(tapBindingSchema.parse(tap('a', 3, 'any')).pattern.kind).toBe('knock');
    const clap = (count: number, side: string) => ({ id: 'c', pattern: { kind: 'clap', count, side }, action: listen });
    expect(tapBindingSchema.safeParse(clap(2, 'any')).success).toBe(true);
    expect(tapBindingSchema.safeParse(clap(3, 'any')).success).toBe(false);
    expect(tapBindingSchema.safeParse(clap(2, 'left')).success).toBe(false);
    expect(tapBindingSchema.safeParse({ ...clap(2, 'any'), pattern: { kind: 'snap', count: 2, side: 'any' } }).success).toBe(false);
  });

  it('tap_side_any_accepted_null_rejected', () => {
    expect(tapBindingSchema.safeParse(tap('a', 3, 'any')).success).toBe(true);
    expect(
      tapBindingSchema.safeParse({
        id: 'a',
        pattern: { count: 3, side: null },
        action: listen,
      }).success,
    ).toBe(false);
  });

  it('hotkey_bindings_cap_12', () => {
    const hk = (i: number) => ({
      id: `h${i}`,
      accelerator: 'Alt+Shift+P',
      action: { kind: 'instruction', text: 'Résume ma journée' },
    });
    const twelve = Array.from({ length: 12 }, (_, i) => hk(i));
    expect(triggersConfigSchema.safeParse(config([], twelve)).success).toBe(true);
    expect(triggersConfigSchema.safeParse(config([], [...twelve, hk(12)])).success).toBe(false);
    expect(triggersConfigSchema.safeParse(config([], [{ ...hk(0), accelerator: '' }])).success).toBe(false);
    expect(
      triggersConfigSchema.safeParse(config([], [{ ...hk(0), action: { kind: 'instruction', text: '' } }])).success,
    ).toBe(false);
    expect(
      triggersConfigSchema.safeParse(
        config(
          [],
          [
            {
              ...hk(0),
              action: { kind: 'instruction', text: 'x'.repeat(501) },
            },
          ],
        ),
      ).success,
    ).toBe(false);
  });

  it('instruction_not_in_core_config', () => {
    const view = triggersConfigCoreSchema.parse(
      config(
        [],
        [
          {
            id: 'h0',
            accelerator: 'Alt+P',
            action: { kind: 'instruction', text: 'secret words' },
          },
        ],
      ),
    );
    expect(JSON.stringify(view)).not.toContain('secret words');
    expect(view.hotkeys[0]!.action).toEqual({ kind: 'instruction' });
    expect(methods['triggers.config'].result).toBe(triggersConfigCoreSchema);
    expect(
      methods['triggers.fire'].params.safeParse({
        source: 'hotkey',
        ruleId: 'h0',
      }).success,
    ).toBe(true);
    expect(
      methods['triggers.fire'].params.safeParse({
        source: 'event',
        ruleId: 'h0',
      }).success,
    ).toBe(false);
    expect(
      methods['triggers.fire'].result.safeParse({
        ok: false,
        reason: 'rate_limited',
      }).success,
    ).toBe(true);
  });

  it('event_conditions_file_and_calendar_bounds', () => {
    const ok = (c: unknown) => eventConditionSchema.safeParse(c).success;
    expect(
      ok({
        kind: 'file_added',
        folder: '/Users/x/Downloads',
        pattern: '*.pdf',
      }),
    ).toBe(true);
    expect(ok({ kind: 'file_added', folder: 'Downloads', pattern: null })).toBe(false);
    expect(ok({ kind: 'file_added', folder: '/' + 'a'.repeat(1024), pattern: null })).toBe(false);
    expect(ok({ kind: 'calendar_soon', minutesBefore: 10, titleMatch: null })).toBe(true);
    expect(ok({ kind: 'calendar_soon', minutesBefore: 0, titleMatch: null })).toBe(false);
    expect(ok({ kind: 'calendar_soon', minutesBefore: 241, titleMatch: null })).toBe(false);
    expect(
      ok({
        kind: 'notice',
        source: 'whatsapp',
        from: null,
        importantOnly: true,
      }),
    ).toBe(true);
    expect(
      ok({
        kind: 'notice',
        source: 'WhatsApp',
        from: null,
        importantOnly: true,
      }),
    ).toBe(false);
    expect(ok({ kind: 'app_opened', bundleId: 'com.apple.Safari' })).toBe(true);
    expect(ok({ kind: 'power', state: 'unlock' })).toBe(true);
    expect(ok({ kind: 'power', state: 'sleep' })).toBe(false);
  });

  it('automation_on_xor_schedule', () => {
    const schedule = { kind: 'daily', times: ['08:00'] };
    const on = { kind: 'power', state: 'wake' };
    expect(exactlyOneAutomationTrigger({ schedule, on: null })).toBe(true);
    expect(exactlyOneAutomationTrigger({ schedule: null, on })).toBe(true);
    expect(exactlyOneAutomationTrigger({ schedule, on })).toBe(false);
    expect(exactlyOneAutomationTrigger({ schedule: null, on: null })).toBe(false);
  });

  it('automation_view_has_exactly_one_of_schedule_and_on', () => {
    const base = { id: 'a1', title: 't', instruction: 'i', state: 'active', nextRunAt: null, lastRun: null, sends: null };
    const schedule = { times: ['08:00'], date: null, repeat: { freq: 'daily', interval: 1 } };
    const on = { kind: 'power', state: 'wake' };
    expect(automationSchema.safeParse({ ...base, schedule, on: null }).success).toBe(true);
    expect(automationSchema.safeParse({ ...base, schedule: null, on }).success).toBe(true);
    expect(automationSchema.safeParse({ ...base, schedule, on }).success).toBe(false);
    expect(automationSchema.safeParse({ ...base, schedule: null, on: null }).success).toBe(false);
  });

  it('core_requests_and_notifications', () => {
    for (const m of ['voice.listen', 'voice.stop', 'ui.ask_open', 'ui.panel_open'] as const) {
      expect(coreMethods[m].params.safeParse({}).success).toBe(true);
      expect(coreMethods[m].result.safeParse({ ok: true }).success).toBe(true);
    }
    const watch = coreMethods['events.watch'];
    expect(watch.params.safeParse({ apps: Array(17).fill('a'), folders: [] }).success).toBe(false);
    expect(watch.params.safeParse({ apps: [], folders: Array(9).fill('/a') }).success).toBe(false);
    expect(
      watch.result.safeParse({
        ok: true,
        folders: [{ path: '/a', ok: false, reason: 'needs_pick' }],
      }).success,
    ).toBe(true);
    expect(
      watch.result.safeParse({
        ok: true,
        folders: [{ path: '/a', ok: false, reason: 'nope' }],
      }).success,
    ).toBe(false);
    expect(
      notifications['system.file_added'].params.safeParse({
        folder: '/a',
        name: 'x'.repeat(256),
        at: 1,
        ownAction: false,
      }).success,
    ).toBe(false);
    expect(
      notifications['system.app_activated'].params.safeParse({
        bundleId: 'com.x',
        at: 1,
        ownAction: true,
      }).success,
    ).toBe(true);
    expect(notifications['system.folder_denied'].params.safeParse({ folder: '/a', reason: 'access_denied' }).success).toBe(true);
    expect(notifications['system.folder_denied'].params.safeParse({ folder: '/a', reason: 'other' }).success).toBe(false);
    expect(
      notifications['triggers.hardware'].params.safeParse({
        sideAvailable: true,
        accelerometer: false,
      }).success,
    ).toBe(true);
  });
});
