import { useEffect, useRef, type CSSProperties, type KeyboardEvent } from 'react';
import fr from '../i18n/fr.json';
import { Icon, type IconName } from '../ui/Icon';
import type { CrownLayout } from './crownLogic';

export type CrownAction = 'talk' | 'today' | 'settings' | 'memory' | 'record';

/** In the layout's order (clockwise; the arrow keys follow it). */
const ITEMS: readonly { id: CrownAction; icon: IconName }[] = [
  { id: 'talk', icon: 'mic' },
  { id: 'today', icon: 'sun' },
  { id: 'settings', icon: 'settings' },
  { id: 'memory', icon: 'waypoints' },
  { id: 'record', icon: 'record' },
];

const STEP: Record<string, number> = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };

/**
 * The orb's crown: five round glass buttons around it, tinted with the accent, springing out from
 * its centre. Arrow keys move between them; Escape folds (handled by the orb window).
 */
export function Crown({
  id,
  layout,
  onAction,
  badge = 0,
  recording = false,
  autoFocus = false,
}: {
  id: string;
  /** Where each button goes (`orb_crown`): the cross, or a ring turned away from a screen edge. */
  layout: CrownLayout;
  onAction: (a: CrownAction) => void;
  /** Ringing reminders, shown on « Aujourd'hui ». */
  badge?: number;
  /** A meeting is being recorded: « Réunion » becomes « Arrêter ». */
  recording?: boolean;
  /** Opened from the keyboard: the first button takes the focus. */
  autoFocus?: boolean;
}) {
  const bar = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (autoFocus) bar.current?.querySelector<HTMLButtonElement>('button')?.focus();
  }, [autoFocus]);
  const onKeyDown = (e: KeyboardEvent) => {
    const step = STEP[e.key];
    if (!step) return;
    e.preventDefault();
    const buttons = [...(bar.current?.querySelectorAll<HTMLButtonElement>('button') ?? [])];
    const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
    buttons[(at + step + buttons.length) % buttons.length]?.focus();
  };
  const t = fr.orb.crown;
  return (
    <div ref={bar} id={id} className="crown" role="toolbar" aria-label={t.label} onKeyDown={onKeyDown}>
      {ITEMS.map((item, i) => {
        const name = item.id === 'record' ? (recording ? t.stop : t.record) : t[item.id];
        const label =
          item.id === 'today' && badge > 0 ? `${t.today} (${badge})` : item.id === 'record' ? (recording ? t.stopLabel : t.recordLabel) : name;
        const at = layout[i]!;
        return (
          <div
            key={item.id}
            className="crown-item"
            data-side={at.labelAbove ? 'top' : 'other'}
            style={{ '--x': `${at.x}px`, '--y': `${at.y}px`, '--i': i } as CSSProperties}
          >
            <button
              type="button"
              className="crown-btn"
              aria-label={label}
              tabIndex={i === 0 ? 0 : -1}
              // Not a drag of the orb window.
              onMouseDown={(e) => e.stopPropagation()}
              onClick={() => onAction(item.id)}
            >
              <Icon name={item.id === 'record' && recording ? 'square' : item.icon} size={20} />
              {item.id === 'today' && badge > 0 && (
                <span className="crown-badge" aria-hidden="true">
                  {badge > 9 ? '9+' : badge}
                </span>
              )}
            </button>
            <span className="crown-label" aria-hidden="true">
              {name}
            </span>
          </div>
        );
      })}
    </div>
  );
}
