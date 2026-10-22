import { useRef, type KeyboardEvent } from 'react';
import { Icon, type IconName } from './Icon';

interface Props<T extends string> {
  label: string;
  /** `tone`: a coloured choice (`online`, `local`, `refuse`) that fills with its colour once selected. */
  options: { value: T; label: string; icon?: IconName; tone?: SegmentTone }[];
  value: T;
  onChange: (value: T) => void;
  /** `large`: tall, full-width segments with bigger icons (choices that matter, like a source's policy). */
  size?: 'regular' | 'large';
}

export type SegmentTone = 'online' | 'local' | 'refuse';

const STEP: Record<string, number> = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };

/** Radio group drawn as a segmented control; arrow keys move the selection (and the focus). */
export function Segmented<T extends string>({ label, options, value, onChange, size = 'regular' }: Props<T>) {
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
    <div ref={group} role="radiogroup" aria-label={label} className="ui-segmented" data-size={size} onKeyDown={onKeyDown}>
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          role="radio"
          aria-checked={o.value === value}
          tabIndex={o.value === value ? 0 : -1}
          data-tone={o.tone}
          onClick={() => onChange(o.value)}
        >
          {o.icon && <Icon name={o.icon} size={size === 'large' ? 18 : 14} />}
          {o.label}
        </button>
      ))}
    </div>
  );
}
