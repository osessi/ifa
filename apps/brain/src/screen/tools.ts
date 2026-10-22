import { z } from 'zod';
import { catalogApp, type CatalogApp, type Start } from '../tasks/catalog.js';
import { READ_FR } from '../tasks/playbooks.fr.js';
import { strictestSource } from '../tasks/policy.js';
import { isOwnerTrigger, TaskReader } from '../tasks/reader.js';
import { startOfDay } from '../tasks/time.js';
import { TOOL_REFUSALS_FR } from '../agent/prompts.fr.js';
import { ownerAbsent } from '../legba/gate.js';
import { unattendedReadVerdict } from '../legba/screen.js';
import { ToolError, type ToolDeps, type ToolSpec } from '../tools/types.js';
import { runScreenTask, screenLook, SCREEN_TASK_TIMEOUT_MS, type ScreenDeps, type ScreenTaskResult } from './loop.js';
import { COMPUTER_USE_CARD_FR, COMPUTER_USE_DESCRIPTION_FR, SCREEN_LOOK_DESCRIPTION_FR, SCREEN_READ_DESCRIPTION_FR, SCREEN_READ_FR } from './prompts.fr.js';

/** What the registry adds to the tool deps for the screen tools; `reader`: the service's, else a new one. */
export type ScreenToolDeps = Omit<ScreenDeps, 'core' | 'settings' | 'appsOpen' | 'toolNames' | 'now'> & { reader?: TaskReader };

/** Errors that mean the task never started: given to the model as `{error, message}`. */
const START_ERRORS = new Set(['no_vision_model', 'no_screen_permission', 'bad_key']);

const useInput = z.object({
  goal: z.string().trim().min(1).max(500).describe('Le but à atteindre à l’écran, précis.'),
  app: z.string().trim().min(1).max(64).optional().describe('Application à utiliser (facultatif).'),
  query: z.string().trim().min(1).max(200).optional().describe('Ce qu’il faut rechercher dans l’application (facultatif).'),
  url: z
    .string()
    .min(1)
    // Bytes, as the core counts them.
    .refine((u) => Buffer.byteLength(u) <= 2048, 'adresse trop longue')
    .refine((u) => URL.canParse(u) && new URL(u).protocol === 'https:', 'https uniquement')
    .optional()
    .describe('Adresse https à ouvrir d’abord, donnée par l’utilisateur (facultatif).'),
});

/** The desktop keeps this many characters of a brain-written card (`protected::CARD_TEXT_MAX_CHARS`). */
const CARD_MAX_CHARS = 2200;
const chars = (s: string) => Array.from(s);

/**
 * App, search and goal are always shown whole: their caps (64 + 200 + 500) fit the card by
 * construction. Only the address may be shortened, and the card says so: an address off the
 * catalog gets the core's own full card before it opens.
 */
function useCard(i: z.infer<typeof useInput>): string {
  const c = COMPUTER_USE_CARD_FR;
  const card = c.title + (i.app ? c.app(i.app) : '') + (i.query ? c.query(i.query) : '') + c.goal(i.goal);
  if (!i.url) return card;
  const room = CARD_MAX_CHARS - chars(card + c.url('') + c.urlCut).length - 1;
  const url = chars(i.url).length <= room ? i.url : `${chars(i.url).slice(0, room).join('')}…${c.urlCut}`;
  return card + c.url(url);
}

export function computerUseTool(deps: ScreenDeps): ToolSpec<z.infer<typeof useInput>, ScreenTaskResult> {
  return {
    name: 'computer_use',
    description: COMPUTER_USE_DESCRIPTION_FR,
    // Every screen action goes through Legba inside the task (screenGate), one by one.
    risk: 'read',
    sideEffects: true,
    output: 'untrusted',
    source: 'screen',
    input: useInput,
    timeoutMs: SCREEN_TASK_TIMEOUT_MS + 10_000,
    // A tainted turn confirms this call: the owner sees the app, search and address the model filled in
    // (an address off the catalog gets the core's own full card before it opens).
    summarize: useCard,
    // The goal is typed on screen with no send card after it: never approved by voice.
    clickOnly: true,
    // The goal is model-written and may carry screen text: never into memory.
    logLabel: 'Contrôler l’écran',
    async run(i, ctx) {
      // Trusted start: the owner's address, else the catalog app's bare start page (searches are typed on screen).
      const start: Start | undefined = i.url ? { kind: 'url', url: i.url } : i.app ? catalogApp(i.app)?.start() : undefined;
      const goal = [i.goal, i.app && `(application : ${i.app})`, i.query && `(à rechercher : ${i.query})`].filter(Boolean).join(' ');
      // An unknown trigger is not the user's: fail closed (the first action confirms).
      const result = await runScreenTask(
        {
          turnId: ctx.turnId,
          goal,
          trigger: ctx.trigger ?? 'event',
          signal: ctx.signal,
          localOnly: ctx.taint.localOnly,
          conversationId: ctx.conversationId,
          tainted: ctx.taint.tainted,
          ...(start ? { start } : {}),
          ...(ctx.automation ? { automation: ctx.automation } : {}),
        },
        deps,
      );
      if (result.error && START_ERRORS.has(result.error)) throw new ToolError(result.error, result.summary);
      // An action needed the owner on a turn they did not start: the turn records it as waiting for them.
      if (result.error === 'owner_absent') throw new ToolError('owner_absent', TOOL_REFUSALS_FR.owner_absent);
      return result;
    },
  };
}

const lookInput = z.object({ question: z.string().trim().min(1).max(300).describe('La question sur ce que montre l’écran.') });

export function screenLookTool(deps: ScreenDeps): ToolSpec<z.infer<typeof lookInput>, { answer: string; sourceOverride?: string; localOnly?: true }> {
  return {
    name: 'screen_look',
    description: SCREEN_LOOK_DESCRIPTION_FR,
    risk: 'read',
    sideEffects: false,
    output: 'untrusted',
    source: 'screen',
    input: lookInput,
    timeoutMs: 60_000,
    summarize: () => 'Regarder l’écran',
    async run(i, ctx) {
      // A read-only read on a turn no owner started: only when the owner is away from an unlocked Mac.
      if (ownerAbsent(ctx.trigger ?? 'event') && unattendedReadVerdict((await deps.presence?.()) ?? null) !== 'run') {
        throw new ToolError('owner_absent', TOOL_REFUSALS_FR.owner_absent);
      }
      const result = await screenLook({ turnId: ctx.turnId, question: i.question, signal: ctx.signal, localOnly: ctx.taint.localOnly }, deps);
      if ('error' in result) throw new ToolError(result.error, result.message);
      return result;
    },
  };
}

const DAY_MS = 86_400_000;
const readInput = z.object({
  app: z.string().trim().min(1).max(64).optional().describe('Gmail, WhatsApp ou Google Agenda ; sans app : la fenêtre au premier plan.'),
  pages: z.number().int().min(1).max(5).default(2).describe('Écrans lus, 1 à 5.'),
  since: z.enum(['today', '24h', '7d']).default('24h').describe('Depuis quand.'),
});
type ReadInput = z.infer<typeof readInput>;
export interface ScreenReadOutput {
  app: string;
  items: { from: string | null; subject: string | null; text: string; at: string }[];
  partial: boolean;
  sourceOverride?: string;
  localOnly?: true;
}

/** `screen_read`: a model-free, read-only list read, in the owner's turn; its source routes the turn. */
export function screenReadTool(reader: TaskReader, deps: Pick<ScreenDeps, 'policyOf' | 'now' | 'presence'>, timeZone: () => string): ToolSpec<ReadInput, ScreenReadOutput> {
  return {
    name: 'screen_read',
    description: SCREEN_READ_DESCRIPTION_FR,
    risk: 'read',
    // It takes the screen.
    sideEffects: true,
    output: 'untrusted',
    source: 'screen',
    input: readInput as z.ZodType<ReadInput>,
    timeoutMs: 60_000,
    summarize: (i) => SCREEN_READ_FR.card(i.app),
    async run(i, ctx) {
      // A read on a turn no owner started (ruling): only while the owner is away from an unlocked Mac.
      if (ownerAbsent(ctx.trigger ?? 'event') && unattendedReadVerdict((await deps.presence?.()) ?? null) !== 'run') {
        throw new ToolError('owner_absent', TOOL_REFUSALS_FR.owner_absent);
      }
      let app: CatalogApp | null = null;
      if (i.app) {
        app = catalogApp(i.app);
        if (!app || app.itemKind === null) throw new ToolError('unknown_app', SCREEN_READ_FR.unknown_app);
      }
      const now = (deps.now ?? (() => new Date()))().getTime();
      const since = i.since === 'today' ? startOfDay(now, timeZone()) : now - (i.since === '7d' ? 7 : 1) * DAY_MS;
      const label = app?.labelFr ?? SCREEN_READ_FR.front;
      const res = await reader.readFor(
        { app, since, pages: i.pages, trigger: ctx.trigger ?? 'event', announceFr: READ_FR.announce(label), signal: ctx.signal, turnId: ctx.turnId },
        // Owner priority only in a turn the owner started.
        isOwnerTrigger(ctx.trigger),
      );
      if (res.status !== 'ok') throw new ToolError(res.reason, READ_FR.unavailable[res.reason](label));
      const source = strictestSource(res.sources, deps.policyOf);
      return {
        app: res.appName,
        items: res.items.map((it) => ({ from: it.from, subject: it.subject, text: it.text, at: new Date(it.at).toISOString() })),
        partial: res.partial,
        ...(source ? { sourceOverride: source } : {}),
        ...(res.localOnly ? { localOnly: true as const } : {}),
      };
    },
  };
}

/** The screen tools over the registry's deps; `toolNames` is read lazily (registry built after). */
export function screenTools(base: ToolDeps, screen: ScreenToolDeps, appsOpen: ScreenDeps['appsOpen'], toolNames: () => string[]): ToolSpec<any, any>[] {
  const { reader = new TaskReader(), ...rest } = screen;
  const timeZone = () => base.timeZone ?? Intl.DateTimeFormat().resolvedOptions().timeZone;
  const deps: ScreenDeps = { ...rest, core: base.core, settings: base.settings, appsOpen, toolNames, now: base.now };
  reader.attach({ ...deps, timeZone });
  // Owner screen tasks stop a running read; reads wait for their session to end.
  const owner: ScreenDeps = { ...deps, core: reader.guard(base.core) };
  return [computerUseTool(owner), screenLookTool(owner), screenReadTool(reader, deps, timeZone)];
}
