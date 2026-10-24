import type { IconName } from '../ui/Icon';

/** Settings sections; mirrored by `SETTINGS_SECTIONS` in the core (`agent.rs`). */
export type SectionId =
  | 'general'
  | 'models'
  | 'voice'
  | 'dictation'
  | 'transcription'
  | 'triggers'
  | 'daily'
  | 'notifications'
  | 'memory'
  | 'screen'
  | 'privacy'
  | 'modules'
  | 'about';

export type SectionGroup = 'ifa' | 'everyday' | 'access' | 'app';

/** Sidebar order. */
export const SECTIONS: readonly { id: SectionId; group: SectionGroup; icon: IconName }[] = [
  { id: 'general', group: 'ifa', icon: 'settings' },
  { id: 'models', group: 'ifa', icon: 'cpu' },
  { id: 'voice', group: 'ifa', icon: 'mic' },
  { id: 'dictation', group: 'ifa', icon: 'keyboard' },
  { id: 'transcription', group: 'ifa', icon: 'audio-lines' },
  { id: 'triggers', group: 'ifa', icon: 'zap' },
  { id: 'daily', group: 'everyday', icon: 'sun' },
  { id: 'notifications', group: 'everyday', icon: 'bell' },
  { id: 'memory', group: 'everyday', icon: 'brain' },
  { id: 'screen', group: 'access', icon: 'monitor' },
  { id: 'privacy', group: 'access', icon: 'shield' },
  { id: 'modules', group: 'access', icon: 'puzzle' },
  { id: 'about', group: 'app', icon: 'info' },
];

export const isSectionId = (v: unknown): v is SectionId => SECTIONS.some((s) => s.id === v);

/** A deep-link anchor (`models.keys`), as the core accepts it. */
export const isAnchor = (v: unknown): v is string =>
  typeof v === 'string' && /^[a-z]+\.[a-z0-9_]{1,40}$/.test(v) && isSectionId(v.split('.')[0]);

/** A validated deep-link target; the anchor's section wins. `null` when nothing is valid. */
export function gotoTarget(section: unknown, anchor: unknown): { section: SectionId; anchor?: string } | null {
  if (isAnchor(anchor)) return { section: anchor.split('.')[0] as SectionId, anchor };
  return isSectionId(section) ? { section } : null;
}
