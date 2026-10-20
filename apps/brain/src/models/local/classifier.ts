import { CLASSIFIER_PROMPT_FR } from '../../agent/prompts.fr.js';
import { ModelError } from '../types.js';
import type { LoadedModel, LocalLlama } from './llama.js';

export type Route = 'simple' | 'general' | 'complex';
const ROUTES: readonly Route[] = ['simple', 'general', 'complex'];

export const CLASSIFY_MAX_TOKENS = 8;
export const CLASSIFY_TIMEOUT_MS = 3_000;

/**
 * Grammaire de la réponse : `{"route":"simple"|"general"|"complex"}`, compacte. La grammaire
 * JSON générique de node-llama-cpp indente sa sortie (retour à la ligne, quatre espaces) et
 * dépasse 8 jetons avant d'écrire la route ; celle-ci tient en 6 jetons environ.
 */
export const ROUTE_GBNF = `root ::= "{\\"route\\":\\"" ( ${ROUTES.map((r) => `"${r}"`).join(' | ')} ) "\\"}"`;

/** Grammaire compilée une fois par modèle chargé. */
const grammars = new WeakMap<LoadedModel, Promise<unknown>>();
function routeGrammar(model: LoadedModel): Promise<unknown> {
  let grammar = grammars.get(model);
  if (!grammar) {
    grammar = model.grammar(ROUTE_GBNF);
    grammars.set(model, grammar);
    grammar.catch(() => grammars.delete(model));
  }
  return grammar;
}

/**
 * Route d'une demande par le modèle local (séquence du classifieur, préfixe fixe en cache) :
 * questions et conversation → `general`. Réponse contrainte par une grammaire JSON, 8 jetons au
 * plus ; au-delà de 3 s, l'appel est annulé et `ModelError` est levée.
 */
export async function classify(text: string, local: LocalLlama, opts: { timeoutMs?: number; signal?: AbortSignal } = {}): Promise<Route> {
  const controller = new AbortController();
  const timeoutMs = opts.timeoutMs ?? CLASSIFY_TIMEOUT_MS;
  const onAbort = () => controller.abort(opts.signal?.reason);
  opts.signal?.addEventListener('abort', onAbort, { once: true });
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => {
      controller.abort(new ModelError('provider', 'classifieur : délai dépassé'));
      reject(new ModelError('provider', 'classifieur : délai dépassé'));
    }, timeoutMs);
  });
  try {
    const run = local.withSequence(1, async (chat, model) => {
      const grammar = await routeGrammar(model);
      const response = await chat.generateResponse(
        [
          { type: 'system', text: CLASSIFIER_PROMPT_FR },
          { type: 'user', text },
        ],
        { grammar, maxTokens: CLASSIFY_MAX_TOKENS, signal: controller.signal },
      );
      return parseRoute(response.response);
    });
    return await Promise.race([run, timeout]);
  } catch (e) {
    if (opts.signal?.aborted) throw opts.signal.reason ?? e;
    throw e instanceof ModelError ? e : new ModelError('provider', `classifieur : ${String((e as Error)?.message ?? e)}`);
  } finally {
    clearTimeout(timer);
    opts.signal?.removeEventListener('abort', onAbort);
  }
}

/**
 * Route lue dans la réponse. La limite de 8 jetons peut couper la fin (`{"route": "compl`) : la
 * grammaire garantit alors un préfixe d'une route, retenu s'il n'en désigne qu'une.
 */
function parseRoute(text: string): Route {
  let route: unknown;
  try {
    route = (JSON.parse(text) as { route?: unknown })?.route;
  } catch {
    const prefix = /"route"\s*:\s*"([a-z]+)/.exec(text)?.[1];
    const matches = prefix ? ROUTES.filter((r) => r.startsWith(prefix)) : [];
    route = matches.length === 1 ? matches[0] : undefined;
  }
  if (!ROUTES.includes(route as Route)) throw new ModelError('provider', 'classifieur : route inconnue');
  return route as Route;
}
