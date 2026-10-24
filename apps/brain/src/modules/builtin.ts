import type { SettingsReader } from '../tools/types.js';

/**
 * Ifa's own tools grouped into built-in modules (« Bô » the owner can switch off). Every
 * registered built-in tool belongs to exactly one (checked against the registry by a test).
 */
export const BUILTIN_MODULES: readonly { id: string; tools: readonly string[] }[] = [
  { id: 'system', tools: ['time_now', 'apps_open', 'system_volume', 'screen_time'] },
  { id: 'files', tools: ['file_file_away', 'file_get', 'files_move', 'files_open', 'files_reveal', 'files_search', 'files_trash'] },
  { id: 'machine', tools: ['computer_use', 'screen_look', 'screen_read'] },
  { id: 'memory', tools: ['memory_forget', 'memory_open_graph', 'memory_remember', 'memory_search'] },
  { id: 'music', tools: ['media_control', 'music_play'] },
  { id: 'weather', tools: ['weather_get'] },
  {
    id: 'reminders',
    tools: ['reminder_change', 'reminder_create', 'reminder_done', 'reminder_list', 'task_add', 'task_done', 'task_list', 'task_remove'],
  },
  { id: 'automations', tools: ['automation_create', 'automation_delete', 'automation_list', 'automation_pause'] },
  { id: 'calendar', tools: ['calendar_events'] },
  { id: 'recap', tools: ['recap_mute', 'recap_now'] },
];

/** Tools of the built-in modules listed in the `modules.disabled` setting (unknown ids ignored). */
export function disabledBuiltinTools(settings: SettingsReader): Set<string> {
  const v = settings.get('modules.disabled');
  const ids = new Set(Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []);
  return new Set(BUILTIN_MODULES.filter((m) => ids.has(m.id)).flatMap((m) => m.tools));
}
