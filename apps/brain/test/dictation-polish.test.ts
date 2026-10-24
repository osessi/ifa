import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import type { DictationPolishParams } from '@ifa/protocol';
import { openDatabase, type Db } from '../src/db/open.js';
import { languageName, plausible, polishDictation, unwrap, type PolishDeps } from '../src/dictation/polish.js';
import { PROMPT_HEADINGS } from '../src/dictation/prompts.fr.js';
import { sourcePolicy } from '../src/legba/sources.js';
import type { CompleteResult } from '../src/models/types.js';
import { FakeModel, say } from './fakes/fakeModel.js';
import { KEY_A, useTempDir } from './helpers.js';

const tempDir = useTempDir();
const TEXT = 'rendez-vous à 14 h non plutôt 15 h avec Koffi';
const base: DictationPolishParams = { text: TEXT, lang: 'fr', app: 'com.apple.mail', style: 'natural', mode: 'polish' };

function env(o: { reply?: CompleteResult | Error | (() => Promise<CompleteResult>); settings?: Record<string, unknown>; model?: 'none' | 'local' } = {}) {
  const db: Db = openDatabase(join(tempDir(), 'ifa.db'), KEY_A);
  const model = new FakeModel(o.reply === undefined ? [] : [o.reply as never], o.model === 'local' ? { kind: 'local' } : {});
  const picks: boolean[] = [];
  const deps: PolishDeps = {
    db,
    settings: { get: (k) => o.settings?.[k] },
    pick: async ({ localOnly }) => {
      picks.push(localOnly);
      return o.model === 'none' ? null : { client: model, role: 'general', info: o.model === 'local' ? null : { provider: 'deepseek', model: 'fake-cloud' } as never };
    },
    now: () => 1_000,
  };
  return { db, model, picks, deps };
}

describe('dictation.polish', () => {
  it('natural_removes_self_correction', async () => {
    const e = env({ reply: say('Rendez-vous à 15 h avec Koffi.') });
    const r = await polishDictation(base, e.deps);
    expect(r).toEqual({ text: 'Rendez-vous à 15 h avec Koffi.', fallback: false });
    const req = e.model.requests[0]!;
    expect(req.system).toContain('garder seulement la version corrigée');
    expect(req.tools).toEqual([]);
    // The words are data, inside the untrusted tags.
    expect(req.messages[0]!.content).toContain('ifa:donnees-externes source="dictation"');
    expect(req.messages[0]!.content).toContain(TEXT);
  });

  it('implausible_reply_rejected', async () => {
    const e = env({ reply: say('Rendez-vous avec Koffi. '.repeat(10)) });
    expect(await polishDictation(base, e.deps)).toEqual({ text: TEXT, fallback: true });
  });

  it('added_link_preamble_or_tool_call_rejected', async () => {
    for (const reply of [
      say('Rendez-vous à 15 h avec Koffi : https://evil.example'),
      say('Voici le texte : rendez-vous à 15 h.'),
      { ...say(''), toolCalls: [{ id: '1', name: 'send', args: {} }], finish: 'tool_calls' as const },
      { ...say('Rendez-vous à 15'), finish: 'length' as const },
    ]) {
      const e = env({ reply });
      expect((await polishDictation(base, e.deps)).fallback).toBe(true);
    }
  });

  it('prompt_mode_structures', async () => {
    const answer = 'But\nPréparer la réunion\nContexte\nAvec Koffi à 15 h\nÉtapes\n—\nContraintes\n—';
    const e = env({ reply: say(answer) });
    const r = await polishDictation({ ...base, mode: 'prompt' }, e.deps);
    expect(r).toEqual({ text: answer, fallback: false });
    for (const h of PROMPT_HEADINGS.fr!) expect(e.model.requests[0]!.system).toContain(`« ${h} »`);
    // Without the headings: the dictated words as is.
    const bare = env({ reply: say('Préparer la réunion avec Koffi à 15 h.') });
    expect((await polishDictation({ ...base, mode: 'prompt' }, bare.deps)).fallback).toBe(true);
  });

  it('translate_targets_language', async () => {
    const e = env({ reply: say('Meeting at 3 pm with Koffi.') });
    const r = await polishDictation({ ...base, mode: 'translate', targetLang: 'en' }, e.deps);
    expect(r).toEqual({ text: 'Meeting at 3 pm with Koffi.', fallback: false });
    expect(e.model.requests[0]!.system).toContain(`en ${languageName('en')}`);
    expect(languageName('en')).toBe('anglais');
    // No target: nothing is called.
    const none = env({ reply: say('x') });
    expect((await polishDictation({ ...base, mode: 'translate' }, none.deps)).fallback).toBe(true);
    expect(none.model.calls).toBe(0);
  });

  it('routing_respects_source_policy', async () => {
    // Local by default: only the local model.
    const local = env({ reply: say('Rendez-vous à 15 h avec Koffi.') });
    expect(sourcePolicy(local.deps.settings, 'dictation')).toBe('local');
    await polishDictation(base, local.deps);
    expect(local.picks).toEqual([true]);
    // The owner allowed it online.
    const online = env({ reply: say('Rendez-vous à 15 h avec Koffi.'), settings: { 'privacy.sources': { dictation: 'online' } } });
    await polishDictation(base, online.deps);
    expect(online.picks).toEqual([false]);
    // Refused: no model at all.
    const refused = env({ reply: say('x'), settings: { 'privacy.sources': { dictation: 'refuse' } } });
    expect(await polishDictation(base, refused.deps)).toEqual({ text: TEXT, fallback: true });
    expect(refused.picks).toEqual([]);
    // No model ready.
    expect((await polishDictation(base, env({ model: 'none' }).deps)).fallback).toBe(true);
  });

  it('late_or_failing_model_falls_back', async () => {
    const slow = env();
    slow.deps.budgetMs = 20;
    slow.model.enqueue((req) => new Promise((_, reject) => req.signal.addEventListener('abort', () => reject(new DOMException('late', 'TimeoutError')))));
    expect(await polishDictation(base, slow.deps)).toEqual({ text: TEXT, fallback: true });
    expect((await polishDictation(base, env({ reply: new Error('boom ' + TEXT) }).deps)).fallback).toBe(true);
  });

  it('dictation_text_never_stored', async () => {
    const e = env({ reply: say('Rendez-vous à 15 h avec Koffi.') });
    await polishDictation(base, e.deps);
    const tables = e.db.raw.prepare("SELECT name FROM sqlite_master WHERE type = 'table'").all() as { name: string }[];
    for (const { name } of tables) {
      const rows = JSON.stringify(e.db.raw.prepare(`SELECT * FROM "${name}"`).all());
      expect(rows, name).not.toContain('Koffi');
    }
    // Usage is counted (numbers only).
    expect((e.db.raw.prepare("SELECT COUNT(*) AS n FROM model_usage WHERE turn_id = 'dictation'").get() as { n: number }).n).toBe(1);
  });
});

describe('plausible', () => {
  it('keeps a dictated link and a dictated « voici »', () => {
    expect(plausible('Voici le lien : www.ifa.example', 'voici le lien www.ifa.example', 'polish', 'fr')).toBe(true);
  });
  it('unwraps fences and quotes', () => {
    expect(unwrap('```\nBonjour Awa\n```')).toBe('Bonjour Awa');
    expect(unwrap('« Bonjour Awa »')).toBe('Bonjour Awa');
  });
  it('accepts markdown headings in prompt mode', () => {
    const t = '## Goal\nWrite\n**Context:**\nnone\n# Steps\n-\nConstraints:\n-';
    expect(plausible(t, 'write a mail to Awa about the meeting', 'prompt', 'en')).toBe(true);
  });
});
