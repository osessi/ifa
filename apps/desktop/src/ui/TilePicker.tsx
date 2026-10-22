import { useRef, type KeyboardEvent, type ReactNode } from 'react';

const STEP: Record<string, number> = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };

/** A radio group of small visual tiles (accent swatches, orb previews); arrow keys move the choice. */
export function TilePicker<T extends string>({
  label,
  options,
  value,
  onChange,
  shape,
}: {
  label: string;
  options: readonly { value: T; label: string; preview: ReactNode }[];
  value: T;
  onChange: (v: T) => void;
  shape: 'swatch' | 'tile';
}) {
  const group = useRef<HTMLDivElement>(null);
  const onKeyDown = (e: KeyboardEvent) => {
    const step = STEP[e.key];
    if (!step) return;
    e.preventDefault();
    const at = options.findIndex((o) => o.value === value);
    const next = (at + step + options.length) % options.length;
    onChange(options[next]!.value);
    group.current?.querySelectorAll<HTMLButtonElement>('[role="radio"]')[next]?.focus();
  };
  return (
    <div ref={group} role="radiogroup" aria-label={label} className="tile-picker" data-shape={shape} onKeyDown={onKeyDown}>
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          role="radio"
          aria-checked={o.value === value}
          aria-label={o.label}
          title={o.label}
          tabIndex={o.value === value ? 0 : -1}
          className="tile"
          onClick={() => onChange(o.value)}
        >
          <span className="tile-preview" aria-hidden="true">
            {o.preview}
          </span>
          {shape === 'tile' && (
            <span className="tile-label" aria-hidden="true">
              {o.label}
            </span>
          )}
        </button>
      ))}
    </div>
  );
}

