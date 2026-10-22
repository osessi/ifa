import { useId } from 'react';

/** The orb mark (static, at rest) and the name « Ifa » in the rounded system face. */
export function Wordmark({ size = 17 }: { size?: number }) {
  const glow = useId();
  const mark = Math.round(size * 1.3);
  return (
    <span className="ui-wordmark" style={{ fontSize: size }}>
      <svg width={mark} height={mark} viewBox="0 0 24 24" aria-hidden="true">
        <defs>
          <radialGradient id={glow} cx="0.4" cy="0.35" r="0.7">
            <stop offset="0" className="ui-wordmark-light" />
            <stop offset="1" className="ui-wordmark-deep" />
          </radialGradient>
        </defs>
        <circle cx="12" cy="12" r="11" fill={`url(#${glow})`} />
        <ellipse className="ui-wordmark-eye" cx="8.6" cy="11.4" rx="2" ry="1.4" />
        <ellipse className="ui-wordmark-eye" cx="15.4" cy="11.4" rx="2" ry="1.4" />
      </svg>
      Ifa
    </span>
  );
}
