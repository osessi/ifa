type Mark = 1 | 2;

interface Props {
  /** Eight marks, one or two strokes each; abstract: no Du sign is named or mapped. */
  marks?: readonly Mark[];
  /** How many marks are lit (0..8). */
  filled: number;
  label?: string;
}

const SINGLES: readonly Mark[] = [1, 1, 1, 1, 1, 1, 1, 1];

/** The Du-mark motif: two columns of four rows, filled in the order a Du is read (right column
 *  top to bottom, then the left one). Used as an abstract progress and consultation glyph. */
export function DuMarks({ marks = SINGLES, filled, label }: Props) {
  const a11y = label ? { role: 'img', 'aria-label': label } : { 'aria-hidden': true };
  return (
    <svg className="ui-du" width={20} height={24} viewBox="0 0 20 24" {...a11y}>
      {marks.slice(0, 8).map((mark, i) => {
        const cx = i < 4 ? 15 : 5;
        const y = (i % 4) * 6 + 1;
        const xs = mark === 2 ? [cx - 2.5, cx + 1] : [cx - 0.75];
        return (
          <g key={i} className="ui-du-mark" data-filled={i < filled || undefined}>
            {xs.map((x) => (
              <rect key={x} x={x} y={y} width={1.5} height={4} rx={0.75} />
            ))}
          </g>
        );
      })}
    </svg>
  );
}
