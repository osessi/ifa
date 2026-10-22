import { useId, useRef, type KeyboardEvent, type ReactNode } from 'react';
import { Badge } from '../ui/Badge';

export interface PresetCard {
  id: string;
  title: string;
  hint: string;
  badge?: string;
  /** Extra control inside the card (the settings' Claude / OpenAI choice). */
  extra?: ReactNode;
}

const STEP: Record<string, number> = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };

/**
 * Preset cards as one radio group (settings « Modèles » and the setup assistant): one tab stop, arrow keys
 * move the selection and the focus (WAI radio group), as `Segmented` does.
 */
export function PresetPicker({
  label,
  cards,
  selected,
  onSelect,
}: {
  label: string;
  cards: readonly PresetCard[];
  selected: string | null;
  onSelect: (id: string) => void;
}) {
  const ids = useId();
  const group = useRef<HTMLDivElement>(null);
  const focusable = selected !== null && cards.some((c) => c.id === selected) ? selected : cards[0]?.id;
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>, at: number) => {
    // Keys typed in a card's own control (`extra`) stay there.
    if (e.target !== e.currentTarget) return;
    if (e.key === ' ' || e.key === 'Enter') {
      e.preventDefault();
      return onSelect(cards[at]!.id);
    }
    const step = STEP[e.key];
    if (!step) return;
    e.preventDefault();
    const next = (at + step + cards.length) % cards.length;
    onSelect(cards[next]!.id);
    group.current?.querySelectorAll<HTMLElement>(':scope > [role="radio"]')[next]?.focus();
  };
  return (
    <div ref={group} className="presets" role="radiogroup" aria-label={label}>
      {cards.map((c, i) => (
        <div
          key={c.id}
          role="radio"
          tabIndex={c.id === focusable ? 0 : -1}
          aria-checked={selected === c.id}
          aria-labelledby={`${ids}-${c.id}`}
          aria-describedby={`${ids}-${c.id}-hint`}
          className="preset"
          onClick={() => onSelect(c.id)}
          onKeyDown={(e) => onKeyDown(e, i)}
        >
          <strong id={`${ids}-${c.id}`}>
            {c.title} {c.badge && <Badge tone="accent">{c.badge}</Badge>}
          </strong>
          <span className="hint" id={`${ids}-${c.id}-hint`}>
            {c.hint}
          </span>
          {c.extra}
        </div>
      ))}
    </div>
  );
}
