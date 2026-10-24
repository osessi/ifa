import { useEffect, useRef, useState, type PointerEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { boxBetween, type Box, type Pt } from './annotate';
import './zone.css';

const t = fr.zone.overlay;

/** The chosen zone over the frozen screen: scrim around it, a hairline edge, Fa's corner marks, its size. */
export function ZoneSelection({ box, width, height, scale = 1 }: { box: Box | null; width: number; height: number; scale?: number }) {
  const scrim = box ? `M0 0H${width}V${height}H0Z M${box.x} ${box.y}h${box.w}v${box.h}h${-box.w}Z` : `M0 0H${width}V${height}H0Z`;
  const tick = 14;
  const corners: [number, number, number, number][] = box
    ? [
        [box.x, box.y, 1, 1],
        [box.x + box.w, box.y, -1, 1],
        [box.x, box.y + box.h, 1, -1],
        [box.x + box.w, box.y + box.h, -1, -1],
      ]
    : [];
  return (
    <>
      <svg className="zone-svg" width={width} height={height} aria-hidden="true">
        <path className="zone-scrim" d={scrim} fillRule="evenodd" />
        {box && <rect className="zone-edge" x={box.x + 0.5} y={box.y + 0.5} width={Math.max(0, box.w - 1)} height={Math.max(0, box.h - 1)} />}
        {/* Two short parallel strokes at each corner, like the marks of a Fa sign. */}
        {corners.map(([x, y, dx, dy]) => (
          <g key={`${dx}${dy}`} className="zone-du">
            <path d={`M${x - dx * 3} ${y + dy * tick}V${y - dy * 3}H${x + dx * tick}`} />
            <path d={`M${x + dx * 4} ${y + dy * tick}V${y + dy * 4}H${x + dx * tick}`} />
          </g>
        ))}
      </svg>
      {box && box.w > 0 && (
        <span className="zone-size" style={{ left: box.x, top: box.y + box.h + 10 > height - 30 ? Math.max(8, box.y - 32) : box.y + box.h + 10 }}>
          {fmt(t.size, { w: Math.round(box.w * scale), h: Math.round(box.h * scale) })}
        </span>
      )}
    </>
  );
}

/** Full-screen overlay (`?view=zone-overlay`): drag a zone, let go to keep it, Esc to cancel. */
export function ZoneOverlay() {
  const [start, setStart] = useState<Pt | null>(null);
  const [end, setEnd] = useState<Pt | null>(null);
  const [size, setSize] = useState({ w: window.innerWidth, h: window.innerHeight });
  const sent = useRef(false);

  useEffect(() => {
    const reset = () => {
      setStart(null);
      setEnd(null);
      sent.current = false;
      setSize({ w: window.innerWidth, h: window.innerHeight });
    };
    const resize = () => setSize({ w: window.innerWidth, h: window.innerHeight });
    const key = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || sent.current) return;
      e.preventDefault();
      sent.current = true;
      setStart(null);
      setEnd(null);
      void invoke('zone_overlay_cancel').catch(() => undefined);
    };
    window.addEventListener('resize', resize);
    window.addEventListener('keydown', key);
    let off: Promise<() => void> | null = null;
    void import('@tauri-apps/api/webviewWindow').then(({ getCurrentWebviewWindow }) => {
      off = getCurrentWebviewWindow().listen('zone-start', reset);
    });
    return () => {
      window.removeEventListener('resize', resize);
      window.removeEventListener('keydown', key);
      void off?.then((f) => f());
    };
  }, []);

  const at = (e: PointerEvent): Pt => [Math.min(size.w, Math.max(0, e.clientX)), Math.min(size.h, Math.max(0, e.clientY))];
  const down = (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || sent.current) return;
    e.currentTarget.setPointerCapture?.(e.pointerId);
    setStart(at(e));
    setEnd(at(e));
  };
  const move = (e: PointerEvent<HTMLDivElement>) => {
    if (start && !sent.current) setEnd(at(e));
  };
  const up = (e: PointerEvent<HTMLDivElement>) => {
    if (!start || sent.current) return;
    const box = boxBetween(start, at(e));
    sent.current = true;
    void invoke('zone_overlay_commit', { rect: box, viewW: size.w, viewH: size.h }).catch(() => undefined);
  };

  const box = start && end ? boxBetween(start, end) : null;
  return (
    <div className="zone-overlay" role="application" aria-label={t.label} onPointerDown={down} onPointerMove={move} onPointerUp={up}>
      <ZoneSelection box={box} width={size.w} height={size.h} scale={window.devicePixelRatio || 1} />
      {!box && (
        <p className="zone-hint" role="status">
          {t.hint}
        </p>
      )}
    </div>
  );
}
