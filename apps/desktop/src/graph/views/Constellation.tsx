import { useEffect, useMemo, useRef, useState, type CSSProperties } from 'react';
import fr from '../../i18n/fr.json';
import { fmt } from '../../i18n/format';
import { hitConstellation, layoutConstellation, type Area } from '../constellation';
import { labelText } from '../labels';
import type { GraphStore } from '../store';
import { THEME } from '../theme';

const t = fr.graph;
const DUST = 140;

/** mulberry32, for the background dust (the same sky on every draw). */
function rng(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let x = a;
    x = Math.imul(x ^ (x >>> 15), x | 1);
    x ^= x + Math.imul(x ^ (x >>> 7), x | 61);
    return ((x ^ (x >>> 14)) >>> 0) / 4_294_967_296;
  };
}

export interface ConstellationProps {
  store: GraphStore;
  version: number;
  mask: number;
  /** Float days (`toDay`): what lies outside is hidden in place. */
  time: { from: number; to: number };
  /** The stage's size, and the free part of it between the HUD bars. */
  size: { w: number; h: number };
  area: Area;
  onPick: (id: string) => void;
  /** Dev bench only. */
  onLayout?: (ms: number) => void;
  onFrame?: (now: number) => void;
}

/**
 * C, the constellation: dots and lines on one canvas (thousands stay smooth, drawn only when something changes),
 * the owner, the hubs, the hovered ring and label in the DOM (buttons for the keyboard and VoiceOver; the arrows
 * walk a focused hub's dots, Enter opens the one shown).
 */
export function Constellation(p: ConstellationProps) {
  const { store, version, mask, time, size, area } = p;
  const canvas = useRef<HTMLCanvasElement>(null);
  const [hovered, setHovered] = useState<number | null>(null);
  /** The dot the keyboard walked to inside a focused hub. */
  const [walk, setWalk] = useState<{ hub: number; slot: number; i: number; n: number } | null>(null);
  const bench = useRef(p);
  bench.current = p;
  const layout = useMemo(() => {
    const t0 = performance.now();
    const l = layoutConstellation(store, mask, area);
    bench.current.onLayout?.(performance.now() - t0);
    return l;
    // `version` stands for the store's content.
  }, [store, version, mask, area.x, area.y, area.w, area.h]);
  const b = store.buffers;
  const visible = (s: number) => b.firstDay[s]! <= time.to && b.lastDay[s]! >= time.from;
  const thisYear = new Date().getFullYear();

  useEffect(() => {
    const c = canvas.current;
    const g = c?.getContext('2d');
    if (!c || !g) return;
    const dpr = Math.min(2, globalThis.devicePixelRatio || 1);
    // Reassigning the size reallocates the backing store: only when it changed.
    const w = Math.round(size.w * dpr);
    const h = Math.round(size.h * dpr);
    if (c.width !== w) c.width = w;
    if (c.height !== h) c.height = h;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, size.w, size.h);
    const { xy, hubOf, hubs, members, cross, radius } = layout;

    g.fillStyle = THEME.white;
    const r = rng(7);
    for (let i = 0; i < DUST; i++) {
      const x = r() * size.w;
      const y = r() * size.h;
      g.globalAlpha = r() * 0.25;
      g.fillRect(x, y, 1.3, 1.3);
    }

    g.lineWidth = 1;
    g.globalAlpha = THEME.alpha.cross;
    g.strokeStyle = THEME.white;
    g.beginPath();
    for (let i = 0; i < cross.length; i += 2) {
      const a = cross[i]!;
      const z = cross[i + 1]!;
      if (!visible(a) || !visible(z)) continue;
      g.moveTo(xy[2 * a]!, xy[2 * a + 1]!);
      g.lineTo(xy[2 * z]!, xy[2 * z + 1]!);
    }
    g.stroke();

    g.globalAlpha = THEME.alpha.core;
    g.strokeStyle = THEME.brass.base;
    g.beginPath();
    for (const h of hubs) {
      g.moveTo(layout.cx, layout.cy);
      g.lineTo(h.x, h.y);
    }
    g.stroke();

    hubs.forEach((h, i) => {
      const color = THEME.groups[h.group].color;
      const mine = members[i]!.filter(visible);
      // Thousands of spokes would fill the cluster: they fade with the count.
      g.globalAlpha = THEME.alpha.hub * Math.min(1, Math.sqrt(60 / Math.max(1, mine.length)));
      g.strokeStyle = color;
      g.beginPath();
      for (const s of mine) {
        g.moveTo(h.x, h.y);
        g.lineTo(xy[2 * s]!, xy[2 * s + 1]!);
      }
      g.stroke();
      // Three opacities by importance: one fill each, whatever the count.
      g.fillStyle = color;
      for (const [lo, hi, alpha] of [
        [0, 0.34, 0.5],
        [0.34, 0.67, 0.7],
        [0.67, 1.01, 0.92],
      ] as const) {
        g.globalAlpha = alpha;
        g.beginPath();
        for (const s of mine) {
          const imp = b.importance[s]!;
          if (imp < lo || imp >= hi) continue;
          g.moveTo(xy[2 * s]! + radius[s]!, xy[2 * s + 1]!);
          g.arc(xy[2 * s]!, xy[2 * s + 1]!, radius[s]!, 0, 2 * Math.PI);
        }
        g.fill();
      }
    });

    g.globalAlpha = 1;
    bench.current.onFrame?.(performance.now());
    // The hover ring is DOM: moving the pointer never redraws the canvas.
  }, [layout, time.from, time.to, size.w, size.h]);

  const at = (e: { clientX: number; clientY: number; currentTarget: Element }) => {
    const r = e.currentTarget.getBoundingClientRect();
    return hitConstellation(layout, e.clientX - r.left, e.clientY - r.top, visible);
  };
  // A new layout or period renumbers what the walk pointed at.
  useEffect(() => setWalk(null), [layout, time.from, time.to]);
  const shown = walk?.slot ?? hovered;
  const hov = shown === null || layout.hubOf[shown] === -1 ? null : shown;
  const step = (hub: number, dir: 1 | -1) => {
    const mine = layout.members[hub]!.filter(visible);
    if (!mine.length) return;
    const i = walk?.hub === hub ? (walk.i + dir + mine.length) % mine.length : dir === 1 ? 0 : mine.length - 1;
    setWalk({ hub, slot: mine[i]!, i, n: mine.length });
  };

  return (
    <div className="gc-view">
      <canvas
        ref={canvas}
        className="gc-canvas"
        style={{ width: size.w, height: size.h, cursor: hov === null ? 'default' : 'pointer' }}
        aria-hidden="true"
        onPointerMove={(e) => setHovered(at(e))}
        onPointerLeave={() => setHovered(null)}
        onClick={(e) => {
          const s = at(e);
          if (s !== null) p.onPick(store.node(s).id);
        }}
      />
      <div className="gc-core" style={{ left: layout.cx, top: layout.cy }} aria-hidden="true">
        <span className="g-orb g-orb-brass" />
        <span className="gc-core-label">{t.you}</span>
      </div>
      {layout.hubs.map((h, hub) => {
        const lead = h.lead === null ? null : store.node(h.lead);
        const name = lead ? labelText(lead, thisYear) : t.types[h.group];
        const c = THEME.groups[h.group];
        return (
          <button
            key={h.group}
            type="button"
            className="gc-hub"
            style={{ left: h.x, top: h.y, '--c': c.color, '--deep': c.deep } as CSSProperties}
            disabled={!lead}
            aria-label={lead ? fmt(t.hubLabel, { group: t.types[h.group], name, n: h.count }) : fmt(t.hubEmpty, { group: t.types[h.group] })}
            aria-describedby={lead ? 'gc-hub-hint' : undefined}
            onClick={() => {
              if (walk?.hub === hub) p.onPick(store.node(walk.slot).id);
              else if (lead) p.onPick(lead.id);
            }}
            onBlur={() => setWalk(null)}
            onKeyDown={(e) => {
              const dir = e.key === 'ArrowRight' || e.key === 'ArrowDown' ? 1 : e.key === 'ArrowLeft' || e.key === 'ArrowUp' ? -1 : 0;
              if (dir) step(hub, dir);
              else if (e.key === 'Escape' && walk) setWalk(null);
              else return;
              // The arrows and Esc stay with the hub (the window maps them to the time cursor and back).
              e.preventDefault();
              e.stopPropagation();
            }}
          >
            <span className="g-orb" aria-hidden="true" />
            <span className="gc-hub-name plain" dir="auto" aria-hidden="true">
              {name}
            </span>
          </button>
        );
      })}
      <span id="gc-hub-hint" className="visually-hidden">
        {t.hubHint}
      </span>
      <p className="visually-hidden" role="status">
        {walk && fmt(t.hubStep, { name: labelText(store.node(walk.slot), thisYear), i: walk.i + 1, n: walk.n })}
      </p>
      {hov !== null && (
        <span
          className="gc-ring"
          style={{ left: layout.xy[2 * hov], top: layout.xy[2 * hov + 1], width: 2 * layout.radius[hov]! + 6, height: 2 * layout.radius[hov]! + 6 }}
          aria-hidden="true"
        />
      )}
      {hov !== null && (
        <span className="gc-tip plain" dir="auto" style={{ left: layout.xy[2 * hov], top: layout.xy[2 * hov + 1]! - layout.radius[hov]! - 6 }} role="tooltip">
          {labelText(store.node(hov), thisYear)}
        </span>
      )}
    </div>
  );
}
