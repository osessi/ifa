import { useEffect, useRef, type CSSProperties, type KeyboardEvent } from 'react';
import fr from '../i18n/fr.json';
import { Icon, type IconName } from '../ui/Icon';
import { CROWN_RING_PX } from './crownLogic';

export type CrownAction = 'talk' | 'today' | 'settings' | 'memory';

/** Clockwise from the top (the arrow keys follow this order). */
const ITEMS: readonly { id: CrownAction; icon: IconName; dx: number; dy: number }[] = [
  { id: 'talk', icon: 'mic', dx: 0, dy: -1 },
  { id: 'today', icon: 'sun', dx: 1, dy: 0 },
  { id: 'settings', icon: 'settings', dx: 0, dy: 1 },
  { id: 'memory', icon: 'waypoints', dx: -1, dy: 0 },
];

const STEP: Record<string, number> = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };

/**
 * The orb's crown: four round glass buttons around it, tinted with the accent, springing out from
 * its centre. Arrow keys move between them; Escape folds (handled by the orb window).
 */
export function Crown({
  id,
  onAction,
  badge = 0,
  autoFocus = false,
}: {
  id: string;
  onAction: (a: CrownAction) => void;
  /** Ringing reminders, shown on « Aujourd'hui ». */
  badge?: number;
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
        const label = item.id === 'today' && badge > 0 ? `${t.today} (${badge})` : t[item.id];
        return (
          <div
            key={item.id}
            className="crown-item"
            data-side={item.dy < 0 ? 'top' : 'other'}
            style={{ '--dx': item.dx, '--dy': item.dy, '--i': i, '--ring': `${CROWN_RING_PX}px` } as CSSProperties}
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
              <Icon name={item.icon} size={20} />
              {item.id === 'today' && badge > 0 && (
                <span className="crown-badge" aria-hidden="true">
                  {badge > 9 ? '9+' : badge}
                </span>
              )}
            </button>
            <span className="crown-label" aria-hidden="true">
              {t[item.id]}
            </span>
          </div>
        );
      })}
    </div>
  );
}
