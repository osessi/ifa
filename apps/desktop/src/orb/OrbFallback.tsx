import { useId } from 'react';
import { accentPref } from '../theme/theme';
import { ACCENT_ORB, LOOKS, PUPIL, toCss, type EyeStyle } from './look';
import type { OrbState } from './orbState';
import { VIEW } from './shaders';

/** Static orb without WebGL2 (or after a lost context): same colours, same eyes, no motion. */
export function OrbFallback({ state, eyes }: { state: OrbState; eyes: EyeStyle }) {
  const id = useId();
  const look = LOOKS[state];
  const [a1] = ACCENT_ORB[accentPref(document.documentElement.dataset.accent)];
  // The rim keeps the accent's own ink: the second ink only lights the sphere's depths (shader).
  const rim = look.toneAmt > 0 ? look.tone : a1;
  const dim = 1 - look.dim;
  const open = Math.max(0.08, look.open);
  const [rx, ry] = eyes === 'pills' ? [0.065, 0.118] : eyes === 'soft' ? [0.143, 0.105] : [0.161, 0.1];
  const corner = eyes === 'almond' ? rx : Math.min(eyes === 'pills' ? rx : 0.084, ry * open);
  return (
    <svg className="orb-fallback" data-testid="orb-fallback" viewBox={`${-VIEW} ${-VIEW} ${2 * VIEW} ${2 * VIEW}`} aria-hidden="true">
      <defs>
        <radialGradient id={`${id}g`} cx="0.42" cy="0.38" r="0.62">
          <stop offset="0" stopColor={toCss(a1, dim)} />
          <stop offset="0.7" stopColor={toCss([0.01, 0.01, 0.02], 1)} />
          <stop offset="1" stopColor={toCss(rim, dim)} />
        </radialGradient>
      </defs>
      <circle r="1" fill={`url(#${id}g)`} />
      {look.sparks > 0 ? <circle r="1.12" fill="none" stroke={toCss(look.tone)} strokeWidth="0.035" strokeDasharray="0.62 1.73" strokeLinecap="round" /> : null}
      {[-0.26, 0.26].map((x) => (
        <g key={x} transform={`translate(${x} -0.05)`}>
          <rect
            x={-rx}
            y={-ry * open}
            width={2 * rx}
            height={2 * ry * open}
            rx={corner}
            ry={eyes === 'almond' ? ry * open : corner}
            fill={toCss([1, 1, 1], dim)}
          />
          {open > 0.5 ? (
            <>
              {look.iris > 0 ? <circle r="0.078" fill={toCss(look.tone)} /> : null}
              <circle r="0.041" fill={toCss(PUPIL)} />
            </>
          ) : null}
        </g>
      ))}
    </svg>
  );
}
