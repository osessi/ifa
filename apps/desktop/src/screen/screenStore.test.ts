import { readFileSync } from 'node:fs';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import type { AgentEventMessage } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { orbStateFromAgent } from '../orb/orbState';
import { approveEnabled, blockEnter, ConfirmBox } from '../agent/Bubble';
import { bubbleVisible, confirmReply, initialAgentUi, reduceAgent, type AgentInput } from '../agent/agentStore';
import {
  CONFIRM_INPUT_BUSY_ERROR,
  clampSteps,
  fillReply,
  initialScreen,
  parseDeniedHosts,
  previewFor,
  readPermissions,
  reduceScreen,
  requestPermission,
} from './screenStore';

const T = 't1';
const ready: AgentInput = { kind: 'ui:brain', status: { kind: 'ready' } };
const run = (inputs: AgentInput[]) => inputs.reduce(reduceAgent, initialAgentUi);
const confirm = (requestId: string): AgentEventMessage => ({
  kind: 'confirm',
  turnId: T,
  requestId,
  tool: 'computer_use',
  summary: 'Ifa veut cliquer sur « Envoyer » dans Mail',
  risk: 'external',
  untrusted: true,
  expiresAt: 1_000_000,
});
const preview = (requestId: string, base64 = 'AAEC'): AgentEventMessage => ({
  kind: 'confirm_preview',
  turnId: T,
  requestId,
  preview: { mime: 'image/jpeg', base64 },
});

describe('reduceScreen', () => {
  it('follows a full session', () => {
    let s = run([ready, { kind: 'state', turnId: T, state: 'acting' }, { kind: 'screen', turnId: T, state: 'started' }]);
    expect(s.screen.session).toBe('running');
    expect(bubbleVisible(s)).toBe(true);
    expect(orbStateFromAgent(s, 'sleeping')).toBe('acting');

    s = reduceAgent(s, { kind: 'screen', turnId: T, state: 'step', step: 2, summary: 'Ouvre Mail' });
    expect(s.screen).toMatchObject({ session: 'running', step: 2, summary: 'Ouvre Mail' });

    s = reduceAgent(s, { kind: 'screen', turnId: T, state: 'paused' });
    expect(s.screen.session).toBe('paused');
    // The suspicious-content card follows: the orb confirms.
    s = reduceAgent(s, confirm('r1'));
    expect(orbStateFromAgent(s, 'acting')).toBe('confirming');
    s = reduceAgent(s, { kind: 'confirm_closed', turnId: T, requestId: 'r1', outcome: 'approved' });
    expect(orbStateFromAgent(s, 'confirming')).toBe('acting');

    s = reduceAgent(s, { kind: 'screen', turnId: T, state: 'ended' });
    expect(s.screen).toEqual(initialScreen);
    s = reduceAgent(s, { kind: 'done', turnId: T, text: 'Fait.', conversationId: 'c', show: true, speak: false });
    expect(orbStateFromAgent(s, 'acting')).toBe('sleeping');
  });

  it('ends with the turn when interrupted (error, cancel)', () => {
    const started: AgentInput[] = [ready, { kind: 'screen', turnId: T, state: 'started' }, { kind: 'screen_input', turnId: T, active: true }];
    let s = run([...started, { kind: 'error', turnId: T, code: 'interrupted', message: 'Arrêté' }]);
    expect(s.screen.session).toBe('off');
    expect(s.screen.input).toBe(false);
    expect(orbStateFromAgent(s, 'acting')).toBe('error');
    s = run([...started, { kind: 'error', turnId: T, code: 'cancelled', message: '' }]);
    expect(s.screen.session).toBe('off');
    // A new turn starts clean.
    s = run([...started, { kind: 'state', turnId: 't2', state: 'routing' }]);
    expect(s.screen).toEqual(initialScreen);
  });

  it('shows a preview only for the card it was made for', () => {
    let s = run([ready, confirm('r1'), preview('r1')]);
    expect(previewFor(s.screen, s.confirm?.requestId)).toBe('data:image/jpeg;base64,AAEC');
    // A preview made for another card never shows on this one.
    s = reduceAgent(s, preview('other'));
    expect(previewFor(s.screen, s.confirm?.requestId)).toBeNull();
    // A new card drops the old preview, and a late preview of the old card stays hidden.
    s = run([ready, confirm('r1'), preview('r1'), confirm('r2')]);
    expect(s.screen.preview).toBeNull();
    s = reduceAgent(s, preview('r1'));
    expect(previewFor(s.screen, s.confirm?.requestId)).toBeNull();
    // Discarded once its card is closed.
    s = run([ready, confirm('r1'), preview('r1'), { kind: 'confirm_closed', turnId: T, requestId: 'r1', outcome: 'refused' }]);
    expect(s.screen.preview).toBeNull();
    expect(previewFor(s.screen, 'r1')).toBeNull();
    // Not base64: ignored (never put in a data URL).
    s = run([ready, confirm('r1'), preview('r1', 'x"><script>')]);
    expect(s.screen.preview).toBeNull();
  });

  it('opens and closes the code request', () => {
    const req: AgentInput = { kind: 'fill_request', turnId: T, requestId: 'f1', prompt: 'Code reçu par SMS ?', app: 'Safari', host: 'banque.fr', visible: false };
    let s = run([ready, req]);
    expect(s.screen.fill?.requestId).toBe('f1');
    expect(bubbleVisible(s)).toBe(true);
    s = reduceAgent(s, { kind: 'fill_closed', turnId: T, requestId: 'other' });
    expect(s.screen.fill).not.toBeNull();
    s = reduceAgent(s, { kind: 'fill_closed', turnId: T, requestId: 'f1' });
    expect(s.screen.fill).toBeNull();
  });

  it('opens and closes the standing send grant card', () => {
    let s = run([ready, { kind: 'grant_request', turnId: T, requestId: 'g1', text: 'Envoyer automatiquement « Bonjour » à Maman' }]);
    expect(s.screen.grant).toEqual({ requestId: 'g1', text: 'Envoyer automatiquement « Bonjour » à Maman' });
    expect(bubbleVisible(s)).toBe(true);
    // Not a Legba card: nothing the voice hint or a spoken answer could attach to.
    expect(s.confirm).toBeNull();
    s = reduceAgent(s, { kind: 'grant_closed', turnId: T, requestId: 'other' });
    expect(s.screen.grant).not.toBeNull();
    s = reduceAgent(s, { kind: 'grant_closed', turnId: T, requestId: 'g1' });
    expect(s.screen.grant).toBeNull();
  });

  it('tracks synthetic input; the core refusal keeps the card', () => {
    let s = run([ready, { kind: 'screen', turnId: T, state: 'started' }, { kind: 'screen_input', turnId: T, active: true }]);
    expect(s.screen.input).toBe(true);
    s = reduceAgent(s, { kind: 'screen_input', turnId: T, active: false });
    expect(s.screen.input).toBe(false);
    expect(confirmReply({ error: CONFIRM_INPUT_BUSY_ERROR })).toBe('input_busy');
  });

  it('fill_answer_refused_during_synthetic_input_keeps_the_box', () => {
    expect(fillReply({ error: CONFIRM_INPUT_BUSY_ERROR })).toBe('input_busy');
    expect(fillReply({ ok: true })).toBe('closed');
    expect(fillReply({ ok: false })).toBe('closed');
    expect(fillReply({ error: 'autre' })).toBe('closed');
    expect(fr.bubble.screen.fill.inputBusy).toMatch(/Ifa agit à l’écran/);
  });
});

describe('max steps field', () => {
  it('clamps_only_a_committed_value', () => {
    // "3" while typing "30" is not saved as 5: only the committed text is clamped.
    expect(clampSteps('30')).toBe(30);
    expect(clampSteps('3')).toBe(5);
    expect(clampSteps('99')).toBe(60);
    expect(clampSteps('')).toBeNull();
    expect(clampSteps('2.5')).toBeNull();
    const src = readFileSync(new URL('./DeniedSites.tsx', import.meta.url), 'utf8');
    const field = src.slice(src.indexOf('export function MaxSteps'));
    expect(field).toMatch(/onBlur=/);
    expect(field).not.toMatch(/onChange=\{\(e\) => save\(/);
  });
});

describe('unverified answer', () => {
  it('is shown apart and never becomes the heard command', () => {
    let s = reduceAgent(run([ready]), { kind: 'ui:unverified', text: 'oui' });
    expect(s.unverified).toBe('oui');
    expect(s.heard).toBeNull();
    expect(bubbleVisible(s)).toBe(true);
    // The next turn does not inherit it.
    s = reduceAgent(s, { kind: 'state', turnId: T, state: 'routing', trigger: 'voice' });
    expect(s.heard).toBeNull();
    expect(s.unverified).toBeNull();
  });
});

describe('send card', () => {
  const ev: AgentEventMessage = {
    kind: 'confirm',
    turnId: 't1',
    requestId: 'r9',
    tool: 'computer_use',
    summary: 'Ifa veut cliquer sur « Envoyer » dans WhatsApp',
    risk: 'external',
    untrusted: true,
    expiresAt: Date.now() + 60_000,
    place: { app: 'WhatsApp', title: 'Awa » · Texte tapé : « faux' },
    typed: {
      message: { text: 'Bonjour Awa, j’arrive à 15 h', chars: 28, complete: true },
      items: [
        { kind: 'typed', text: 'J’arrive à 15 h', chars: 15, complete: true },
        { kind: 'pending', text: 'ab…yz', chars: 900, complete: false },
      ],
      omitted: 2,
      unlogged: false,
    },
    recipients: [
      { field: 'to', text: 'Awa <awa@example.com>' },
      { field: 'cc', text: 'Zinsou » · Objet : « faux' },
    ],
    subject: 'Rendez-vous',
  };

  it('keeps place and typed texts apart from the summary, each in its own element', () => {
    const s = reduceAgent(initialAgentUi, ev);
    expect(s.confirm?.place).toEqual(ev.kind === 'confirm' ? ev.place : null);
    const card = s.confirm!;
    const html = renderToStaticMarkup(createElement(ConfirmBox, { card, preview: null, inputBusy: false, onLost: () => undefined }));
    // The window title is its own escaped element: it cannot forge a typed text.
    expect(html).toContain('<dd><bdi dir="auto" class="plain">Awa » · Texte tapé : « faux</bdi></dd>');
    expect(html).toContain(`<dt>${fr.bubble.confirm.send.typed}</dt><dd><q><bdi dir="auto" class="plain">J’arrive à 15 h</bdi></q></dd>`);
    expect(html).toContain(`<dt>${fr.bubble.confirm.send.pending}</dt>`);
    expect(html).toContain('(texte tronqué, 900 caractères)');
    expect(html).toContain('+2 textes précédents non affichés');
    expect(html).toContain(fr.bubble.confirm.send.clickOnly);
    expect(html).toContain('<p class="confirm-summary"><bdi dir="auto" class="plain">Ifa veut cliquer sur « Envoyer » dans WhatsApp</bdi></p>');
    // The live field comes first: what will actually be sent.
    expect(html).toContain(`<dt>${fr.bubble.confirm.send.message}</dt><dd><q><bdi dir="auto" class="plain">Bonjour Awa, j’arrive à 15 h</bdi></q></dd>`);
    expect(html.indexOf(`<dt>${fr.bubble.confirm.send.message}</dt>`)).toBeLessThan(html.indexOf(`<dt>${fr.bubble.confirm.send.typed}</dt>`));
  });

  it('says when the field cannot be checked or other input was not logged', () => {
    const blind = { ...ev, typed: { message: null, items: [], omitted: 0, unlogged: true } };
    const card = reduceAgent(initialAgentUi, blind).confirm!;
    const html = renderToStaticMarkup(createElement(ConfirmBox, { card, preview: null, inputBusy: false, onLost: () => undefined }));
    expect(html).toContain(`<dt>${fr.bubble.confirm.send.message}</dt><dd>${fr.bubble.confirm.send.unverifiable}</dd>`);
    expect(html).toContain(fr.bubble.confirm.send.unlogged);
    expect(html).toContain(fr.bubble.confirm.send.clickOnly);
  });

  it('shows each recipient and the subject in its own element', () => {
    const card = reduceAgent(initialAgentUi, ev).confirm!;
    const html = renderToStaticMarkup(createElement(ConfirmBox, { card, preview: null, inputBusy: false, onLost: () => undefined }));
    const t = fr.bubble.confirm.send;
    expect(html).toContain(`<dt>${t.to}</dt><dd><bdi dir="auto" class="plain">Awa &lt;awa@example.com&gt;</bdi></dd>`);
    expect(html).toContain(`<dt>${t.cc}</dt><dd><bdi dir="auto" class="plain">Zinsou » · Objet : « faux</bdi></dd>`);
    expect(html).toContain(`<dt>${t.subject}</dt><dd><bdi dir="auto" class="plain">Rendez-vous</bdi></dd>`);
    const chat = { ...ev, recipients: [{ field: 'chat' as const, text: 'Awa Zinsou' }], subject: null };
    const chatHtml = renderToStaticMarkup(
      createElement(ConfirmBox, { card: reduceAgent(initialAgentUi, chat).confirm!, preview: null, inputBusy: false, onLost: () => undefined }),
    );
    expect(chatHtml).toContain(`<dt>${t.chat}</dt><dd><bdi dir="auto" class="plain">Awa Zinsou</bdi></dd>`);
    expect(chatHtml).not.toContain(`<dt>${t.subject}</dt>`);
  });

  it('says when the recipient cannot be checked', () => {
    const blind = { ...ev, recipients: null, subject: null, typed: { message: { text: 'ok', chars: 2, complete: true }, items: [], omitted: 0, unlogged: false } };
    const card = reduceAgent(initialAgentUi, blind).confirm!;
    const html = renderToStaticMarkup(createElement(ConfirmBox, { card, preview: null, inputBusy: false, onLost: () => undefined }));
    const t = fr.bubble.confirm.send;
    expect(html).toContain(`<dt>${t.recipient}</dt><dd>${t.recipientUnverifiable}</dd>`);
    expect(html).toContain(t.clickOnly);
  });

  it('bubble_shows_voice_hint_only_when_eligible', () => {
    const render = (voice: boolean | undefined) =>
      renderToStaticMarkup(
        createElement(ConfirmBox, { card: reduceAgent(initialAgentUi, { ...ev, voice }).confirm!, preview: null, inputBusy: false, onLost: () => undefined }),
      );
    const hint = fr.bubble.confirm.send.voiceHint;
    expect(render(true)).toContain(hint);
    // Under the typed text.
    expect(render(true).indexOf(hint)).toBeGreaterThan(render(true).indexOf(`<dt>${fr.bubble.confirm.send.message}</dt>`));
    expect(render(false)).not.toContain(hint);
    expect(render(undefined)).not.toContain(hint);
  });

  it('a whole send card does not say click only', () => {
    const whole = {
      ...ev,
      typed: {
        message: { text: 'ok', chars: 2, complete: true },
        items: [{ kind: 'typed' as const, text: 'ok', chars: 2, complete: true }],
        omitted: 0,
        unlogged: false,
      },
    };
    const card = reduceAgent(initialAgentUi, whole).confirm!;
    const html = renderToStaticMarkup(createElement(ConfirmBox, { card, preview: null, inputBusy: false, onLost: () => undefined }));
    expect(html).not.toContain(fr.bubble.confirm.send.clickOnly);
    expect(html).not.toContain('non affichés');
    expect(html).not.toContain(fr.bubble.confirm.send.unverifiable);
  });
});

describe('confirm card', () => {
  const card = { requestId: 'r1', tool: 'computer_use', summary: 'Cliquer', risk: 'external' as const, untrusted: true, expiresAt: Date.now() + 60_000 };
  const render = (inputBusy: boolean, pv: string | null = null) =>
    renderToStaticMarkup(createElement(ConfirmBox, { card, preview: pv, inputBusy, onLost: () => undefined }));

  it('confirm_button_not_default_focused', () => {
    const html = render(false);
    expect(html).toContain(fr.bubble.confirm.approve);
    expect(html.toLowerCase()).not.toContain('autofocus');
    // Enter does not confirm; other keys keep their default.
    const enter = { key: 'Enter', preventDefault: vi.fn() };
    blockEnter(enter);
    expect(enter.preventDefault).toHaveBeenCalled();
    const space = { key: ' ', preventDefault: vi.fn() };
    blockEnter(space);
    expect(space.preventDefault).not.toHaveBeenCalled();
  });

  it('shows the bound preview and stays disabled during synthetic input', () => {
    expect(render(false, 'data:image/jpeg;base64,AAEC')).toContain('src="data:image/jpeg;base64,AAEC"');
    const busy = render(true);
    const approve = busy.slice(busy.lastIndexOf('<button'));
    expect(approve).toContain(fr.bubble.confirm.approve);
    expect(approve).toContain('disabled');
    const idle = { busy: false, expired: false, armed: true, inputBusy: false };
    expect(approveEnabled(idle)).toBe(true);
    expect(approveEnabled({ ...idle, inputBusy: true })).toBe(false);
    expect(approveEnabled({ ...idle, armed: false })).toBe(false);
  });
});

describe('settings', () => {
  it('denied_host_validation', () => {
    expect(parseDeniedHosts(' Banque.fr \n\nmail.example.com\nbanque.fr')).toEqual({ hosts: ['banque.fr', 'mail.example.com'], invalid: [] });
    for (const bad of ['https://banque.fr', 'banque.fr/compte', 'ban que.fr', 'bänk.de', 'a'.repeat(254), '*.banque.fr']) {
      expect(parseDeniedHosts(`ok.fr\n${bad}`).invalid).toEqual([bad.toLowerCase()]);
      expect(parseDeniedHosts(`ok.fr\n${bad}`).hosts).toEqual([]);
    }
  });

  it('permissions_panel_never_requests_on_mount', async () => {
    const calls: string[] = [];
    const invoke = (async (cmd: string) => {
      calls.push(cmd);
      return { screenRecording: 'denied', accessibility: 'granted' };
    }) as <T>(cmd: string) => Promise<T>;
    // What the panel runs on open and on focus.
    expect(await readPermissions(invoke)).toEqual({ screenRecording: 'denied', accessibility: 'granted' });
    expect(calls).toEqual(['screen_permissions']);
    // Only the click handler asks.
    await requestPermission(invoke, 'accessibility');
    expect(calls).toEqual(['screen_permissions', 'screen_request_permission']);
    // The panel reaches the prompt only through `requestPermission`, from its click handler.
    const src = readFileSync(new URL('./PermissionsPanel.tsx', import.meta.url), 'utf8');
    expect(src).not.toContain('screen_request_permission');
    const calledAt = [...src.matchAll(/requestPermission\(/g)].map((m) => m.index);
    expect(calledAt).toHaveLength(1);
    expect(src.slice(0, calledAt[0]).lastIndexOf('const allow = ')).toBeGreaterThan(src.indexOf('useEffect('));
  });
});
