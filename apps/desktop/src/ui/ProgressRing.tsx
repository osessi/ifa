interface Props {
  /** 0 to 1; `null` while the progress is unknown. */
  value: number | null;
  label: string;
  size?: number;
}

const R = 9;
const CIRCUMFERENCE = 2 * Math.PI * R;

export function ProgressRing({ value, label, size = 20 }: Props) {
  const fraction = value === null ? 0.25 : Math.min(1, Math.max(0, value));
  return (
    <svg
      className="ui-ring"
      data-indeterminate={value === null || undefined}
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={value === null ? undefined : Math.round(fraction * 100)}
      width={size}
      height={size}
      viewBox="0 0 24 24"
    >
      <circle className="ui-ring-track" cx="12" cy="12" r={R} />
      <circle
        className="ui-ring-fill"
        cx="12"
        cy="12"
        r={R}
        strokeDasharray={CIRCUMFERENCE}
        strokeDashoffset={CIRCUMFERENCE * (1 - fraction)}
      />
    </svg>
  );
}
