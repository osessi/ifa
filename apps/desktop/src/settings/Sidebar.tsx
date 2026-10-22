import type { KeyboardEvent } from 'react';
import fr from '../i18n/fr.json';
import { Icon } from '../ui/Icon';
import { SECTIONS, type SectionGroup, type SectionId } from './sections';

const GROUPS: readonly SectionGroup[] = ['ifa', 'everyday', 'access', 'app'];
export const tabId = (id: SectionId) => `settings-tab-${id}`;
export const PANEL_ID = 'settings-panel';

const MOVE: Record<string, (at: number, count: number) => number> = {
  ArrowDown: (at, count) => (at + 1) % count,
  ArrowUp: (at, count) => (at - 1 + count) % count,
  Home: () => 0,
  End: (_, count) => count - 1,
};

/** Vertical tab list of the sections; arrow keys, Home and End move the selection and the focus. */
export function Sidebar({ section, onSelect }: { section: SectionId; onSelect: (id: SectionId) => void }) {
  const onKeyDown = (e: KeyboardEvent) => {
    const move = MOVE[e.key];
    if (!move) return;
    const next = move(SECTIONS.findIndex((s) => s.id === section), SECTIONS.length);
    e.preventDefault();
    const id = SECTIONS[next]!.id;
    onSelect(id);
    document.getElementById(tabId(id))?.focus();
  };
  return (
    <div role="tablist" aria-orientation="vertical" aria-label={fr.settings.nav.label} className="settings-nav" onKeyDown={onKeyDown}>
      {GROUPS.map((g) => (
        <div key={g} className="settings-nav-group" role="group" aria-labelledby={`settings-group-${g}`}>
          <div className="settings-nav-heading" id={`settings-group-${g}`}>
            {fr.settings.nav.groups[g]}
          </div>
          {SECTIONS.filter((s) => s.group === g).map((s) => (
            <button
              key={s.id}
              type="button"
              role="tab"
              id={tabId(s.id)}
              aria-selected={s.id === section}
              aria-controls={PANEL_ID}
              tabIndex={s.id === section ? 0 : -1}
              className="settings-tab"
              onClick={() => onSelect(s.id)}
            >
              <span className="settings-tab-icon">
                <Icon name={s.icon} size={14} />
              </span>
              <span className="settings-tab-label">{fr.settings.nav.sections[s.id]}</span>
            </button>
          ))}
        </div>
      ))}
    </div>
  );
}
