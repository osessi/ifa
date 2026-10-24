import { z } from 'zod';
import type { Db } from '../db/open.js';
import { wrapUntrusted } from '../legba/untrusted.js';
import { BUILTIN_MODULES } from '../modules/builtin.js';
import { RemoteError } from '../rpc/server.js';
import { getSetting } from '../settings/store.js';
import { appsOpenTool } from './apps.js';
import { automationCreateTool, automationDeleteTool, automationListTool, automationPauseTool } from './automations.js';
import { calendarEventsTool } from './calendar.js';
import { droppedFileTools, filesMoveTool, filesOpenTool, filesRevealTool, filesSearchTool, filesTrashTool } from './files.js';
import { mediaControlTool, musicPlayTool } from './media.js';
import { recapMuteTool, recapNowTool } from './recap.js';
import { reminderChangeTool, reminderCreateTool, reminderDoneTool, reminderListTool } from './reminders.js';
import { taskAddTool, taskDoneTool, taskListTool, taskRemoveTool } from './tasks.js';
import { memoryTools } from './memory.js';
import { memoryGraphTool } from './memoryGraph.js';
import { screenTimeTool } from './screenTime.js';
import { timeNowTool } from './time.js';
import { ToolError, type SettingsReader, type ToolDeps, type ToolSpec } from './types.js';
import { volumeTool } from './volume.js';
import { weatherTool } from './weather.js';
import { screenTools, type ScreenToolDeps } from '../screen/tools.js';

export { ToolError, type SettingsReader, type ToolDeps };

// Chaque outil a son propre type d'entrée et de sortie ; la boucle valide l'entrée par `input`.
export type AnyToolSpec = ToolSpec<any, any>;

/** Schéma JSON d'un outil, tel qu'envoyé aux fournisseurs. */
export interface ToolJsonSchema {
  name: string;
  description: string;
  parameters: { type: 'object' } & Record<string, unknown>;
}

export interface ToolRegistry {
  get(name: string): AnyToolSpec | undefined;
  /** Ordre fixe (alphabétique) : le préfixe du prompt reste identique d'un appel à l'autre (cache). */
  list(): AnyToolSpec[];
  names(): string[];
  toJsonSchemas(): ToolJsonSchema[];
}

export const TOOL_NAME_RE = /^[a-z][a-z0-9_]{0,63}$/;

/**
 * Names of every tool, known without building the registry (memory extraction looks for them).
 * Includes the screen loop's internal `screen_credential`.
 */
export const TOOL_NAMES: readonly string[] = [
  'apps_open',
  'automation_create',
  'automation_delete',
  'automation_list',
  'automation_pause',
  'calendar_events',
  'computer_use',
  'file_file_away',
  'file_get',
  'files_move',
  'files_open',
  'files_reveal',
  'files_search',
  'files_trash',
  'media_control',
  'memory_forget',
  'memory_open_graph',
  'memory_remember',
  'memory_search',
  'music_play',
  'recap_mute',
  'recap_now',
  'reminder_change',
  'reminder_create',
  'reminder_done',
  'reminder_list',
  'screen_credential',
  'screen_look',
  'screen_read',
  'screen_time',
  'system_volume',
  'task_add',
  'task_done',
  'task_list',
  'task_remove',
  'time_now',
  'weather_get',
];

/** Built-in module of each built-in tool. */
const MODULE_OF = new Map(BUILTIN_MODULES.flatMap((m) => m.tools.map((t) => [t, m.id] as const)));

export interface RegistryOptions {
  /** Tools of installed modules, merged and sorted with the built-ins. */
  extraTools?: AnyToolSpec[];
  /** Names left out (switched-off modules). */
  disabledTools?: ReadonlySet<string>;
}

/**
 * Outils de l'étape 3, plus `computer_use` et `screen_look` avec `screen`, et ceux de la mémoire si
 * `deps.memory`, plus `opts.extraTools`, moins `opts.disabledTools`. Aucun n'atteint l'OS ni le
 * réseau autrement que par `deps`.
 */
export function createRegistry(deps: ToolDeps, screen?: ScreenToolDeps, opts: RegistryOptions = {}): ToolRegistry {
  let names: string[] = [];
  const builtins: AnyToolSpec[] = [
    // A switched-off « system » module also stops the screen task from opening apps.
    ...(screen ? screenTools(deps, screen, opts.disabledTools?.has('apps_open') ? null : appsOpenTool(deps), () => names) : []),
    timeNowTool(deps),
    weatherTool(deps),
    calendarEventsTool(deps),
    filesSearchTool(deps),
    filesOpenTool(deps),
    filesRevealTool(deps),
    filesTrashTool(deps),
    filesMoveTool(deps),
    appsOpenTool(deps),
    automationCreateTool(deps),
    automationListTool(deps),
    automationPauseTool(deps),
    automationDeleteTool(deps),
    volumeTool(deps),
    mediaControlTool(deps),
    musicPlayTool(deps),
    recapMuteTool(deps),
    recapNowTool(deps),
    reminderCreateTool(deps),
    reminderListTool(deps),
    reminderChangeTool(deps),
    reminderDoneTool(deps),
    taskAddTool(deps),
    taskListTool(deps),
    taskDoneTool(deps),
    taskRemoveTool(deps),
    ...(deps.memory
      ? [...memoryTools(deps, deps.memory), memoryGraphTool(deps, deps.memory), screenTimeTool(deps, deps.memory), ...droppedFileTools(deps, deps.memory)]
      : []),
  ];
  for (const tool of builtins) {
    if (!TOOL_NAMES.includes(tool.name)) throw new Error(`tool missing from TOOL_NAMES: ${tool.name}`);
    tool.module = MODULE_OF.get(tool.name);
  }
  const all = [...builtins, ...(opts.extraTools ?? [])].sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  const byName = new Map<string, AnyToolSpec>();
  for (const tool of all) {
    if (!TOOL_NAME_RE.test(tool.name)) throw new Error(`nom d'outil invalide : ${tool.name}`);
    if (byName.has(tool.name)) throw new Error(`outil en double : ${tool.name}`);
    byName.set(tool.name, tool);
  }
  const tools = all.filter((t) => !opts.disabledTools?.has(t.name));
  for (const n of opts.disabledTools ?? []) byName.delete(n);
  names = tools.map((t) => t.name);
  const schemas = tools.map((tool) => {
    const raw = tool.jsonSchema ? structuredClone(tool.jsonSchema) : (z.toJSONSchema(tool.input, { io: 'input' }) as Record<string, unknown>);
    const { $schema: _ignored, ...parameters } = raw;
    if (parameters.type !== 'object') throw new Error(`entrée non objet : ${tool.name}`);
    return { name: tool.name, description: tool.description, parameters } as ToolJsonSchema;
  });
  return {
    get: (name) => byName.get(name),
    list: () => [...tools],
    names: () => tools.map((t) => t.name),
    toJsonSchemas: () => schemas.map((s) => structuredClone(s)),
  };
}

/** Réglages lus dans la base, à chaque appel (un changement prend effet aussitôt). */
export const settingsFromDb = (db: Db): SettingsReader => ({ get: (key) => getSetting(db, key) });

/** Taille maximale, avant encadrement, d'une sortie d'outil rendue au modèle. */
export const TOOL_OUTPUT_MAX_CHARS = 8_000;

/**
 * Texte rendu au modèle pour la sortie d'un outil : JSON tronqué à `maxChars` (avant
 * l'encadrement, pour que la balise fermante reste entière), encadré par `wrapUntrusted` si
 * l'outil rend du contenu non fiable. Les clés symboles (jeton d'annulation) ne sont pas
 * sérialisées.
 */
export function renderToolOutput(
  spec: Pick<ToolSpec, 'output' | 'source'>,
  output: unknown,
  maxChars: number = TOOL_OUTPUT_MAX_CHARS,
): string {
  let content = JSON.stringify(output) ?? 'null';
  if (content.length > maxChars) {
    // Jamais de moitié de paire de substitution (émoji…) à la coupure.
    const high = content.charCodeAt(maxChars - 1);
    const end = high >= 0xd800 && high <= 0xdbff ? maxChars - 1 : maxChars;
    content = `${content.slice(0, end)}…`;
  }
  return spec.output === 'untrusted' ? wrapUntrusted({ source: spec.source ?? 'tool', content }).text : content;
}

const CORE_ERRORS: Record<number, [string, string]> = {
  [-32000]: ['timeout', 'Le système ne répond pas.'],
  [-32020]: ['invalid', 'Demande refusée par le système.'],
  [-32021]: ['not_found', 'Introuvable.'],
  [-32022]: ['unsupported', 'Non disponible sur ce système.'],
  [-32023]: ['failed', "L'action a échoué."],
  [-32024]: ['approval_required', "L'accord de l'utilisateur est requis."],
  [-32025]: ['app_denied', 'Application interdite par les réglages.'],
};

/**
 * Erreur d'outil sous la forme rendue au modèle. Le message d'une erreur inattendue n'est jamais
 * repris (chemins, détails internes) : seulement un code et un texte fixe.
 */
export function toolErrorOf(e: unknown): { error: string; message: string } {
  if (e instanceof ToolError) return { error: e.code, message: e.message };
  if (e instanceof RemoteError) {
    const [error, message] = CORE_ERRORS[e.code] ?? ['failed', "L'action a échoué."];
    return { error, message };
  }
  if (e instanceof Error && (e.name === 'AbortError' || e.name === 'TimeoutError')) {
    return { error: 'timeout', message: 'Délai dépassé.' };
  }
  return { error: 'internal', message: 'Erreur interne.' };
}
