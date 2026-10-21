import { describe, expect, it } from 'vitest';
import { agentEventSchema, coreMethods, notifications, ScreenErrorCode } from '../src/index';

const act = coreMethods['screen.act'].params;
const base = { sessionId: 's', snapshotId: 's:1' };
const click = { kind: 'click', target: { kind: 'element', id: 3 }, button: 'left', count: 1 };

describe('screen methods', () => {
  it('screen_methods_reject_bad_params', () => {
    expect(act.safeParse({ ...base, action: click }).success).toBe(true);
    expect(act.safeParse({ ...base, action: { kind: 'wait', ms: 5000 } }).success).toBe(false);
    expect(act.safeParse({ ...base, action: { kind: 'wait', ms: 3000 } }).success).toBe(true);
    expect(act.safeParse({ ...base, action: { ...click, count: 3 } }).success).toBe(false);
    expect(act.safeParse({ ...base, action: { ...click, count: 2 } }).success).toBe(true);
    expect(act.safeParse({ ...base, action: { ...click, button: 'right' } }).success).toBe(true);
    const { button: _button, ...noButton } = click;
    expect(act.safeParse({ ...base, action: noButton }).success).toBe(false);
    expect(act.safeParse({ ...base, action: { kind: 'type', text: 'a'.repeat(2001) } }).success).toBe(false);
    expect(act.safeParse({ ...base, action: { kind: 'type', text: 'a'.repeat(2000) } }).success).toBe(true);
    expect(
      act.safeParse({ ...base, action: { kind: 'click', target: { kind: 'point', x: Infinity, y: 1 }, button: 'left', count: 1 } })
        .success,
    ).toBe(false);
    expect(act.safeParse({ ...base, action: { kind: 'scroll', dx: 0, dy: 51 } }).success).toBe(false);
    expect(act.safeParse({ ...base, action: click, declaredRisk: 'financial', approval: 'a'.repeat(64) }).success).toBe(
      true,
    );
    expect(act.safeParse({ ...base, action: click, declaredRisk: 'harmless' }).success).toBe(false);
  });

  it('observe_result_carries_image_and_tree', () => {
    const r = coreMethods['screen.observe'].result;
    const ok = {
      snapshotId: 's:1',
      app: { bundleId: null, name: 'Notes' },
      windowTitle: null,
      url: null,
      masked: false,
      image: { mime: 'image/jpeg', base64: 'AAAA', width: 10, height: 10, region: { x: 0, y: 0, w: 5, h: 5 } },
      ax: [
        {
          id: 1,
          role: 'AXButton',
          label: 'Envoyer',
          value: null,
          secure: false,
          frame: { x: 0, y: 0, w: 1, h: 1 },
          enabled: true,
          focused: false,
          pressable: true,
          depth: 1,
        },
      ],
      axTruncated: false,
    };
    expect(r.safeParse(ok).success).toBe(true);
    expect(r.safeParse({ ...ok, image: null, ax: null }).success).toBe(true);
    expect(r.safeParse({ ...ok, image: { ...ok.image, mime: 'image/png' } }).success).toBe(false);
  });

  it('classify_and_session_shapes', () => {
    expect(coreMethods['screen.session.start'].params.safeParse({ turnId: 't' }).success).toBe(true);
    expect(coreMethods['screen.session.start'].params.safeParse({}).success).toBe(false);
    expect(
      coreMethods['screen.classify'].result.safeParse({ risk: 'consequential', reason: 'send', targetLabel: null }).success,
    ).toBe(true);
    expect(
      coreMethods['screen.permissions'].result.safeParse({ screenRecording: 'granted', accessibility: 'unsupported' })
        .success,
    ).toBe(true);
    expect(
      coreMethods['screen.act'].result.safeParse({ changed: true, globalRatio: 0.1, localRatio: null }).success,
    ).toBe(true);
    expect(notifications['screen.interrupted'].params.safeParse({ sessionId: 's', reason: 'user_mouse' }).success).toBe(
      true,
    );
    expect(notifications['screen.interrupted'].params.safeParse({ sessionId: 's', reason: 'other' }).success).toBe(false);
  });

  it('screen_agent_events_and_error_codes', () => {
    expect(agentEventSchema.safeParse({ kind: 'screen', state: 'step', step: 2, summary: 'clic' }).success).toBe(true);
    expect(agentEventSchema.safeParse({ kind: 'screen', state: 'running' }).success).toBe(false);
    const preview = { mime: 'image/jpeg', base64: 'AAAA' };
    expect(agentEventSchema.safeParse({ kind: 'confirm_preview', requestId: 'r', preview }).success).toBe(true);
    for (const code of ['interrupted', 'no_screen_permission', 'screen_unchanged', 'screen_refused']) {
      expect(agentEventSchema.safeParse({ kind: 'error', code, message: 'm' }).success).toBe(true);
    }
    expect(ScreenErrorCode.ApprovalRequired).toBe(-32024);
    expect(ScreenErrorCode.PermissionMissing).toBe(-32030);
    expect(ScreenErrorCode.OutOfBounds).toBe(-32036);
  });

  it('credential_and_fill_shapes', () => {
    const fill = coreMethods['screen.fill_credential'].params;
    const ok = { ...base, passwordElement: 4, account: 'moi', approval: 'a'.repeat(64) };
    expect(fill.safeParse(ok).success).toBe(true);
    expect(fill.safeParse({ ...ok, usernameElement: 2 }).success).toBe(true);
    expect(fill.safeParse({ ...ok, approval: undefined }).success).toBe(false);
    expect(fill.safeParse({ ...ok, password: 'x' }).success).toBe(false);
    const ask = coreMethods['screen.fill_from_user'].params;
    expect(ask.safeParse({ ...base, element: 1, prompt: 'Code ?' }).success).toBe(true);
    expect(ask.safeParse({ ...base, element: 1, prompt: 'x'.repeat(121) }).success).toBe(false);
    expect(ask.safeParse({ ...base, element: 1, prompt: 'Code ?', approval: 'a'.repeat(64) }).success).toBe(false);
    expect(coreMethods['credentials.list'].params.safeParse(base).success).toBe(true);
    expect(coreMethods['credentials.list'].params.safeParse({ host: 'x.com' }).success).toBe(false);
    expect(coreMethods['credentials.list'].result.safeParse({ accounts: ['moi'] }).success).toBe(true);
    const req = { kind: 'fill_request', requestId: 'r', prompt: 'p', app: 'Safari', host: null, visible: true };
    expect(agentEventSchema.safeParse(req).success).toBe(true);
    expect(agentEventSchema.safeParse({ kind: 'fill_closed', requestId: 'r' }).success).toBe(true);
    expect(agentEventSchema.safeParse({ kind: 'screen_input', active: true }).success).toBe(true);
    expect(agentEventSchema.safeParse({ kind: 'screen_input', active: 'yes' }).success).toBe(false);
  });
});
