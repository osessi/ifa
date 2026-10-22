import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ScreenAction } from '@ifa/protocol';
import type { Db } from '../src/db/open.js';
import { decide } from '../src/legba/policy.js';
import { UNTRUSTED_RULES_FR } from '../src/legba/untrusted.js';
import { screenLook } from '../src/screen/loop.js';
import { COMPUTER_USE_CARD_FR, COMPUTER_USE_DESCRIPTION_FR, SCREEN_LOOK_DESCRIPTION_FR, SCREEN_LOOK_PROMPT_FR, screenSystemPromptFr } from '../src/screen/prompts.fr.js';
import { computerUseTool } from '../src/screen/tools.js';
import { PLAYBOOKS_FR } from '../src/tasks/playbooks.fr.js';
import { CATALOG } from '../src/tasks/catalog.js';
import { say } from './fakes/fakeModel.js';
import type { FakeScreenOptions } from './fakes/fakeScreenCore.js';
import { ECO, screenHarness, step, type ScreenHarness } from './fakes/screenHarness.js';
import { useTempDir } from './helpers.js';

// Expectations below use the macOS app ids and words (picked when the modules load).
vi.hoisted(() => {
  process.env.IFA_TEST_OS ??= 'macos';
});

const tmp = useTempDir();
const dbs: Db[] = [];
afterEach(() => {
  for (const db of dbs.splice(0)) db.close();
});

type Args = Parameters<typeof screenHarness>;
function setup(script: Args[1], screen: Args[2], opts: Args[3] = {}): ScreenHarness {
  const h = screenHarness(tmp(), script, screen, opts);
  dbs.push(h.db);
  return h;
}

const ctx = () => ({
  turnId: 't1',
  callId: 'c1',
  signal: new AbortController().signal,
  trigger: 'voice' as const,
  taint: { tainted: false, localOnly: false },
  conversationId: 'conv',
});
const methods = (h: ScreenHarness) => h.core.calls.map((c) => c.method);
const afterStart = (h: ScreenHarness) => methods(h).slice(methods(h).indexOf('screen.session.start') + 1);
const typeIn = (id: number, text: string): ScreenAction => ({
  kind: 'type',
  text,
  target: { kind: 'element', id },
});

const LOCAL_VISION = {
  'models.roles': { ...ECO, vision: { provider: 'ollama', model: 'qwen-vl' } },
  'models.custom': [{ provider: 'ollama', model: 'qwen-vl', tools: true, vision: true }],
};

const GMAIL = {
  url: 'https://mail.google.com/mail/u/0/#inbox',
  title: 'Boîte de réception - Gmail',
  nodes: [{ id: 1, label: 'Rechercher dans les messages', role: 'AXTextField' }],
};
const DESKTOP = {
  app: { bundleId: 'com.apple.finder', name: 'Finder' },
  nodes: [{ label: 'Bureau', role: 'AXGroup' }],
};

describe('catalog-started tasks', () => {
  it('catalog_start_opens_url_first', async () => {
    let modelCallsAtOpen = -1;
    let h: ScreenHarness;
    h = setup([step({ kind: 'done', summary: 'Trois mails.' })], {
      screens: { desktop: DESKTOP, inbox: GMAIL },
      start: 'desktop',
      next: (_s, a) => {
        if (a.kind !== 'open_url') return undefined;
        modelCallsAtOpen = h.model.requests.length;
        return 'inbox';
      },
    });
    const result = await computerUseTool(h.deps).run({ goal: 'lis mes nouveaux mails', app: 'mail', query: 'Koffi' }, ctx());
    expect(result).toMatchObject({ status: 'done' });
    expect(afterStart(h)[0]).toBe('screen.open_url');
    // A bare catalog start: no card, no token; the search is typed on screen afterwards.
    expect(h.core.calls.find((c) => c.method === 'screen.open_url')!.params).toEqual({
      sessionId: 'sess-1',
      url: 'https://mail.google.com/mail/u/0/#inbox',
    });
    expect(modelCallsAtOpen).toBe(0);
    expect(h.events.filter((e) => e.kind === 'confirm')).toEqual([]);
    expect(JSON.stringify(h.model.requests[0]!.messages)).toContain('Koffi');
  });

  it('app_start_goes_through_gate', async () => {
    const screens: FakeScreenOptions = {
      screens: {
        desktop: DESKTOP,
        wa: {
          app: { bundleId: 'net.whatsapp.WhatsApp', name: 'WhatsApp' },
          nodes: [{ id: 1, label: 'Rechercher' }],
        },
      },
      start: 'desktop',
      next: (_s, a) => (a.kind === 'open_app' ? 'wa' : undefined),
    };
    const ok = setup([step({ kind: 'done', summary: 'ouvert' })], screens, {
      settings: LOCAL_VISION,
    });
    expect(await computerUseTool(ok.deps).run({ goal: 'ouvre la discussion avec Awa', app: 'WhatsApp' }, ctx())).toMatchObject({ status: 'done' });
    expect(afterStart(ok).slice(0, 2)).toEqual(['apps.resolve', 'system.open']);

    const denied = setup([step({ kind: 'done', summary: 'ouvert' })], screens, {
      settings: {
        ...LOCAL_VISION,
        'legba.denied_apps': ['com.apple.WhatsApp'],
      },
    });
    expect(await computerUseTool(denied.deps).run({ goal: 'ouvre la discussion avec Awa', app: 'wa' }, ctx())).toMatchObject({ status: 'refused' });
    expect(methods(denied)).not.toContain('system.open');
    expect(methods(denied)).not.toContain('screen.observe');
    expect(denied.model.requests).toHaveLength(0);
  });

  it('local_only_start_refused_before_opening_without_local_model', async () => {
    const h = setup([step({ kind: 'done', summary: 'ouvert' })], {
      screens: {
        desktop: DESKTOP,
        wa: { app: { bundleId: 'net.whatsapp.WhatsApp', name: 'WhatsApp' }, source: 'whatsapp', localOnly: true, nodes: [] },
      },
      start: 'desktop',
      next: (_s, a) => (a.kind === 'open_app' ? 'wa' : undefined),
    });
    // Default settings: an online vision model only.
    expect(await computerUseTool(h.deps).run({ goal: 'ouvre la discussion avec Awa', app: 'WhatsApp' }, ctx())).toMatchObject({ status: 'refused' });
    expect(methods(h)).not.toContain('system.open');
    expect(methods(h)).not.toContain('screen.observe');
    expect(h.model.requests).toHaveLength(0);
  });

  it('owner_url_opens_only_after_the_card', async () => {
    const url = 'https://inscription.example.com/compte';
    const screens: FakeScreenOptions = {
      screens: {
        desktop: DESKTOP,
        form: { url, nodes: [{ id: 1, label: 'Nom', role: 'AXTextField' }] },
      },
      start: 'desktop',
      next: (_s, a) => (a.kind === 'open_url' ? 'form' : undefined),
    };
    const yes = setup([step({ kind: 'done', summary: 'page ouverte' })], screens, { approve: true });
    expect(await computerUseTool(yes.deps).run({ goal: 'inscris-moi', url }, ctx())).toMatchObject({ status: 'done' });
    expect(yes.events.find((e) => e.kind === 'confirm')).toMatchObject({
      action: { tool: 'screen.open_url', params: { url } },
    });
    expect(yes.core.calls.find((c) => c.method === 'screen.open_url')!.params).toEqual({ sessionId: 'sess-1', url, approval: 'click-token' });

    const no = setup([step({ kind: 'done', summary: 'page ouverte' })], screens, { approve: false });
    expect(await computerUseTool(no.deps).run({ goal: 'inscris-moi', url }, ctx())).toMatchObject({ status: 'refused' });
    expect(methods(no)).not.toContain('screen.open_url');
    expect(no.model.requests).toHaveLength(0);
  });

  it('tainted_turn_confirms_a_model_filled_url', () => {
    const h = setup([], { screens: { desktop: DESKTOP }, start: 'desktop' });
    const tool = computerUseTool(h.deps);
    const input = {
      goal: 'inscris-moi',
      url: 'https://inscription.example.com/',
    };
    expect(decide(tool, input, { tainted: true }, h.deps.policy()).kind).toBe('confirm');
    // The owner sees the address the model filled in.
    expect(tool.summarize(input)).toContain('https://inscription.example.com/');
  });

  it('tainted_turn_card_shows_app_query_and_goal_in_full', () => {
    const h = setup([], { screens: { desktop: DESKTOP }, start: 'desktop' });
    const tool = computerUseTool(h.deps);
    // The desktop keeps 2200 characters of a brain-written card; the card is click-only.
    const max = 2200;
    expect(tool.clickOnly).toBe(true);
    const goal = `Koffi ${'g'.repeat(488)} secret`;
    const query = `Zinsou ${'q'.repeat(189)} fin`;
    const input = { goal, app: 'a'.repeat(64), query, url: 'https://inscription.example.com/' };
    expect(decide(tool, input, { tainted: true }, h.deps.policy()).kind).toBe('confirm');
    const card = tool.summarize(input);
    expect(Array.from(card).length).toBeLessThanOrEqual(max);
    expect(card).toContain(input.app);
    expect(card).toContain(query);
    expect(card).toContain(goal);
    expect(card).toContain(input.url);
    expect(card).not.toContain(COMPUTER_USE_CARD_FR.urlCut);

    // Only the address may be shortened (the core gives it its own full card), and the card says so.
    const url = `https://example.com/${'u'.repeat(2020)}`;
    const long = { ...input, url };
    const cut = tool.summarize(long);
    expect(Array.from(cut).length).toBeLessThanOrEqual(max);
    expect(cut).toContain(goal);
    expect(cut).toContain(query);
    expect(cut).toContain('https://example.com/uuu');
    expect(cut).not.toContain(url);
    expect(cut).toContain(COMPUTER_USE_CARD_FR.urlCut);
  });

  it('url_input_https_only', () => {
    const h = setup([], { screens: { desktop: DESKTOP }, start: 'desktop' });
    const { input } = computerUseTool(h.deps);
    const ok = (url: string) => input.safeParse({ goal: 'ouvre', url }).success;
    expect(ok('https://example.com/a')).toBe(true);
    expect(ok('http://example.com/a')).toBe(false);
    expect(ok('javascript:alert(1)')).toBe(false);
    expect(ok('file:///etc/passwd')).toBe(false);
    expect(ok('pas une adresse')).toBe(false);
    expect(ok(`https://example.com/${'a'.repeat(2048)}`)).toBe(false);
    // Bytes, like the core: 1100 « é » are 2200 bytes.
    expect(ok(`https://example.com/${'é'.repeat(1100)}`)).toBe(false);
    expect(input.safeParse({ goal: 'ouvre', query: 'x'.repeat(201) }).success).toBe(false);
    expect(input.safeParse({ goal: 'ouvre', app: 'x'.repeat(65) }).success).toBe(false);
  });

  it('playbook_in_trusted_header_only', async () => {
    const h = setup([step({ kind: 'scroll', dx: 0, dy: 1 }), step({ kind: 'done', summary: 'fin' })], { screens: { inbox: GMAIL }, start: 'inbox' });
    await h.run();
    const [first, second] = h.model.requests;
    const text = (first!.messages[0]!.content as { type: string; text?: string }[])[0]!.text!;
    const [header, untrusted] = text.split('<ifa:donnees-externes');
    expect(header).toContain(PLAYBOOKS_FR.gmail);
    expect(untrusted).not.toContain(PLAYBOOKS_FR.gmail);
    // The system prompt keeps the same bytes.
    expect(first!.system).toBe(screenSystemPromptFr(UNTRUSTED_RULES_FR));
    expect(second!.system).toBe(first!.system);

    const other = setup([step({ kind: 'done', summary: 'fin' })], {
      screens: { s: { url: 'https://example.com/', nodes: [] } },
      start: 's',
    });
    await other.run();
    for (const p of Object.values(PLAYBOOKS_FR)) expect(JSON.stringify(other.model.requests[0]!.messages)).not.toContain(p);
  });

  it('playbooks_cover_the_catalog', () => {
    expect(Object.keys(PLAYBOOKS_FR).sort()).toEqual(CATALOG.map((a) => a.id).sort());
    for (const p of Object.values(PLAYBOOKS_FR)) expect(p.length).toBeLessThanOrEqual(600);
    expect(PLAYBOOKS_FR.gmail).toMatch(/raccourci/);
    expect(PLAYBOOKS_FR.youtube).toContain('transcription');
  });

  it('human_pace_for_messaging_only', async () => {
    const wa = setup(
      [step(typeIn(1, 'J’arrive à 15 h'), 'input'), step({ kind: 'scroll', dx: 0, dy: 1 }), step({ kind: 'done', summary: 'fin' })],
      {
        screens: {
          wa: {
            app: { bundleId: 'net.whatsapp.WhatsApp', name: 'WhatsApp' },
            source: 'whatsapp',
            localOnly: true,
            nodes: [{ id: 1, label: 'Message', role: 'AXTextArea' }],
          },
        },
        start: 'wa',
      },
      { settings: LOCAL_VISION },
    );
    expect(await wa.run()).toMatchObject({ status: 'done' });
    const [typed, scrolled] = wa.core.calls.filter((c) => c.method === 'screen.act');
    expect(typed!.params).toMatchObject({ pace: 'human' });
    expect(scrolled!.params).not.toHaveProperty('pace');

    const yt = setup([step(typeIn(1, 'cuisine béninoise'), 'input'), step({ kind: 'done', summary: 'fin' })], {
      screens: {
        yt: {
          url: 'https://www.youtube.com/',
          nodes: [{ id: 1, label: 'Rechercher', role: 'AXTextField' }],
        },
      },
      start: 'yt',
    });
    expect(await yt.run()).toMatchObject({ status: 'done' });
    expect(yt.core.calls.find((c) => c.method === 'screen.act')!.params).not.toHaveProperty('pace');
  });

  it('account_page_backstop_ends_task', async () => {
    for (const url of ['https://myaccount.google.com/security', 'https://mail.google.com/mail/u/0/#settings/fwdandpop']) {
      const h = setup([step({ kind: 'done', summary: 'fin' })], {
        screens: { s: { url, nodes: [] } },
        start: 's',
      });
      expect(await h.run(), url).toMatchObject({ status: 'refused' });
      expect(h.model.requests).toHaveLength(0);
      expect(methods(h).at(-1)).toBe('screen.session.end');
    }
    const inbox = setup([step({ kind: 'done', summary: 'fin' })], {
      screens: { inbox: GMAIL },
      start: 'inbox',
    });
    expect(await inbox.run()).toMatchObject({ status: 'done' });
  });

  it('restore_front_only_on_a_normal_finish', async () => {
    const screens: FakeScreenOptions = {
      screens: { s: { url: 'https://example.com/', nodes: [] } },
      start: 's',
    };
    const done = setup([step({ kind: 'done', summary: 'fin' })], screens);
    await done.run({ restoreFront: true });
    expect(done.core.calls.find((c) => c.method === 'screen.session.start')!.params).toMatchObject({ restoreFront: true });
    expect(done.core.calls.find((c) => c.method === 'screen.session.end')!.params).toEqual({ sessionId: 'sess-1', restoreFront: true });

    const failed = setup([step({ kind: 'fail', reason: 'impossible' })], screens);
    await failed.run({ restoreFront: true });
    expect(failed.core.calls.find((c) => c.method === 'screen.session.end')!.params).toEqual({ sessionId: 'sess-1' });

    const controller = new AbortController();
    const cancelled = setup([() => (controller.abort(), step({ kind: 'done', summary: 'fin' }))], screens);
    expect(await cancelled.run({ restoreFront: true, signal: controller.signal })).toMatchObject({ status: 'interrupted' });
    expect(cancelled.core.calls.find((c) => c.method === 'screen.session.end')!.params).toEqual({ sessionId: 'sess-1' });

    // An interactive task leaves the owner on the result.
    const plain = setup([step({ kind: 'done', summary: 'fin' })], screens);
    await computerUseTool(plain.deps).run({ goal: 'fais-le' }, ctx());
    expect(plain.core.calls.find((c) => c.method === 'screen.session.start')!.params).not.toHaveProperty('restoreFront');
    expect(plain.core.calls.find((c) => c.method === 'screen.session.end')!.params).toEqual({ sessionId: 'sess-1' });
  });
});

describe('look and advise', () => {
  it('screen_look_advises_without_acting', async () => {
    const h = setup([say('Le meilleur coup : le cavalier en f3.')], {
      screens: {
        board: {
          url: 'https://jeux.example.com/partie',
          nodes: [{ id: 1, label: 'Plateau', role: 'AXGroup' }],
        },
      },
      start: 'board',
    });
    const result = await screenLook(
      {
        turnId: 't1',
        question: 'quel est le bon coup ?',
        signal: new AbortController().signal,
      },
      h.deps,
    );
    expect(result).toMatchObject({
      answer: 'Le meilleur coup : le cavalier en f3.',
    });
    expect(methods(h).filter((m) => m === 'screen.act' || m === 'screen.classify')).toEqual([]);
    expect(h.model.requests[0]!.tools).toEqual([]);
    expect(h.model.requests[0]!.system).toContain(SCREEN_LOOK_PROMPT_FR);
  });

  it('screen_look_refuses_account_pages', async () => {
    const h = setup([say('Votre mot de passe est…')], {
      screens: { s: { url: 'https://myaccount.google.com/security', nodes: [] } },
      start: 's',
    });
    const result = await screenLook({ turnId: 't1', question: 'que vois-tu ?', signal: new AbortController().signal }, h.deps);
    expect(result).toMatchObject({ error: 'screen_refused' });
    expect(h.model.requests).toHaveLength(0);
    expect(methods(h).at(-1)).toBe('screen.session.end');
  });

  it('look_prompts_are_site_neutral', () => {
    const sites = /chess|échec|echec|lichess|gmail|whatsapp|youtube|google|agenda|facebook|instagram/i;
    for (const p of [SCREEN_LOOK_PROMPT_FR, SCREEN_LOOK_DESCRIPTION_FR, COMPUTER_USE_DESCRIPTION_FR]) expect(p).not.toMatch(sites);
    // Look may judge and advise from the model's own knowledge, never act.
    expect(SCREEN_LOOK_PROMPT_FR).toMatch(/conseill/);
    expect(SCREEN_LOOK_DESCRIPTION_FR).toMatch(/conseill/);
    // Acting on advice is an ordinary computer_use task.
    expect(COMPUTER_USE_DESCRIPTION_FR).toContain('joue ce coup');
  });
});
