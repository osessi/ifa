import type { ReactNode } from 'react';
import { Badge } from '../ui/Badge';

export interface PresetCard {
  id: string;
  title: string;
  hint: string;
  badge?: string;
  /** Extra control inside the card (the settings' Claude / OpenAI choice). */
  extra?: ReactNode;
}

/** Preset cards as one radio group (settings « Modèles » and the setup assistant). */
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
  return (
    <div className="presets" role="radiogroup" aria-label={label}>
      {cards.map((c) => (
        <div
          key={c.id}
          role="radio"
          tabIndex={0}
          aria-checked={selected === c.id}
          className="preset"
          onClick={() => onSelect(c.id)}
          onKeyDown={(e) => {
            if (e.key === ' ' || e.key === 'Enter') {
              e.preventDefault();
              onSelect(c.id);
            }
          }}
        >
          <strong>
            {c.title} {c.badge && <Badge tone="accent">{c.badge}</Badge>}
          </strong>
          <span className="hint">{c.hint}</span>
          {c.extra}
        </div>
      ))}
    </div>
  );
}
