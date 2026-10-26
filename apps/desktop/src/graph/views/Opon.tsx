import { useMemo, useState, type CSSProperties } from 'react';
import fr from '../../i18n/fr.json';
import { fmt } from '../../i18n/format';
import type { ForgetTarget } from '@ifa/protocol';
import type { Area } from '../constellation';
import { toDay } from '../filters';
import { agoText } from '../hud/Timeline';
import { labelText } from '../labels';
import { layoutOpon, type Bead } from '../opon';
import type { GraphStore } from '../store';
import { Button } from '../../ui/Button';
import { THEME } from '../theme';
import { forgetTarget } from '../hud/inspectorLogic';

const t = fr.graph;
const DAY_MS = 86_400_000;
/** The left column: the month rail on top, the legend below. */
const SIDE_W = 226;
const LEGEND_H = 250;
/** A sector chip's box, to keep them apart. */
const CHIP = { w: 118, h: 28 };
const MONTHS = 7;
const monthShort = new Intl.DateTimeFormat('fr-FR', { month: 'short' });
const monthYear = new Intl.DateTimeFormat('fr-FR', { month: 'short', year: 'numeric' });
const dayShort = new Intl.DateTimeFormat('fr-FR', { day: 'numeric', month: 'short' });

export type MonthFilter = { key: string; from: number; to: number } | null;

export interface OponProps {
  store: GraphStore;
  version: number;
  filter: { mask: number; from: number; to: number };
  area: Area;
  /** Where the bead card goes (the inspector's place). */
  panel: Area;
  month: MonthFilter;
  onMonth: (m: MonthFilter) => void;
  onPick: (id: string) => void;
  /** « Demander à Ifa » about the bead. */
  onAsk: (id: string) => void;
  /** « Oublier… »: the window confirms, then forgets. */
  onForget: (target: ForgetTarget, id: string) => void;
}

/** Local month `[from, to)` of `YYYY-MM`, in float days. */
function monthRange(key: string): { from: number; to: number } {
  const [y, m] = key.split('-').map(Number) as [number, number];
  return { from: toDay(new Date(y, m - 1, 1).getTime()), to: toDay(new Date(y, m, 1).getTime()) };
}
const monthKey = (ms: number) => {
  const d = new Date(ms);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}`;
};

/** A ring's bead: what the side card says about it, from the loaded graph only (no core call). */
function beadFacts(store: GraphStore, slot: number) {
  const n = store.node(slot);
  const near = [...store.neighbours(slot)].map((s) => store.node(s));
  const moments = near.filter((x) => x.kind === 'episode').sort((a, b) => b.firstAt - a.firstAt);
  const kind =
    n.kind === 'entity' ? (fr.memory.kinds as Record<string, string>)[n.subkind] : n.kind === 'episode' ? (t.sources as Record<string, string>)[n.subkind] : undefined;
  const days = Math.max(0, Math.floor((Date.now() - n.lastAt) / DAY_MS));
  return {
    kind: kind ?? '',
    memories: moments.length,
    links: near.length - moments.length,
    last: days < 1 ? t.timeline.today : agoText(days),
    recent: moments.slice(0, 3),
  };
}

/**
 * A, the « Aperçu des données »: the Opon ring (owner at the centre, a sector per category, a bead per node with
 * its radial label and importance bar), the legend, the month rail, and a card for the bead under the pointer
 * or the keyboard. A click opens the bead's fan (B).
 */
export function Opon(p: OponProps) {
  const { store, version, filter, area, panel } = p;
  const ring = useMemo(
    () => layoutOpon(store, filter, { x: area.x + SIDE_W, y: area.y, w: area.w - SIDE_W, h: area.h }),
    [store, version, filter.mask, filter.from, filter.to, area.x, area.y, area.w, area.h],
  );
  const months = useMemo(() => {
    const counts = new Map<string, number>();
    for (const s of store.live()) {
      const n = store.node(s);
      if (n.kind === 'episode') counts.set(monthKey(n.firstAt), (counts.get(monthKey(n.firstAt)) ?? 0) + 1);
    }
    const latest = [...counts.keys()].sort().at(-1);
    if (!latest) return [];
    const [y, m] = latest.split('-').map(Number) as [number, number];
    const most = Math.max(...counts.values());
    return Array.from({ length: MONTHS }, (_, i) => {
      const at = new Date(y, m - 1 - i, 1).getTime();
      const key = monthKey(at);
      return { key, label: (i === 0 ? monthYear : monthShort).format(at), share: (counts.get(key) ?? 0) / most };
    });
  }, [store, version]);
  const [hot, setHot] = useState<number | null>(null);
  const thisYear = new Date().getFullYear();
  const sel: Bead | undefined = ring.beads.find((b) => b.slot === hot) ?? ring.beads.reduce<Bead | undefined>((a, b) => (!a || b.importance > a.importance ? b : a), undefined);
  const facts = sel ? beadFacts(store, sel.slot) : null;
  // Beads stand for entities and moments; a month cluster (synthesised) has nothing to forget.
  const selTarget = sel ? forgetTarget({ kind: store.node(sel.slot).kind, id: store.node(sel.slot).id }) : null;
  const { cx, cy, r } = ring;
  // Sector chips inside the ring, largest sectors first; one that would cover another stays in the legend only.
  const chips: { s: (typeof ring.sectors)[number]; x: number; y: number }[] = [];
  for (const sec of [...ring.sectors].sort((a, b) => b.shown - a.shown)) {
    const a = (sec.mid * Math.PI) / 180;
    const [x, y] = [cx + r.cat * Math.cos(a), cy + r.cat * Math.sin(a)];
    if (chips.every((c) => Math.abs(c.x - x) > CHIP.w || Math.abs(c.y - y) > CHIP.h)) chips.push({ s: sec, x, y });
  }

  return (
    <div className="go-view">
      <nav className="go-rail" style={{ left: area.x, top: area.y, height: Math.max(120, area.h - LEGEND_H) }} aria-label={t.ring.months}>
        {months.map((mo) => (
          <button
            key={mo.key}
            type="button"
            className="go-month"
            aria-pressed={p.month?.key === mo.key}
            onClick={() => p.onMonth(p.month?.key === mo.key ? null : { key: mo.key, ...monthRange(mo.key) })}
          >
            <span className="go-month-bar" style={{ width: Math.round(10 + 34 * mo.share) }} aria-hidden="true" />
            {mo.label}
          </button>
        ))}
      </nav>
      <svg className="go-svg" aria-hidden="true">
        <circle cx={cx} cy={cy} r={r.node} className="go-ring" />
        <circle cx={cx} cy={cy} r={r.node - 18} className="go-ring-brass" />
        <circle cx={cx} cy={cy} r={r.bar0 - 10} className="go-ring" />
        <circle cx={cx} cy={cy} r={r.spoke} className="go-ring-core" />
        {ring.beads.map((b) => {
          const a = (b.angle * Math.PI) / 180;
          const [cos, sin] = [Math.cos(a), Math.sin(a)];
          const color = THEME.groups[b.group].color;
          const on = b.slot === sel?.slot;
          return (
            <g key={b.slot} stroke={color}>
              <line x1={cx + r.spoke * cos} y1={cy + r.spoke * sin} x2={b.x} y2={b.y} strokeOpacity={on ? 0.9 : 0.14} />
              <line
                x1={cx + r.bar0 * cos}
                y1={cy + r.bar0 * sin}
                x2={cx + (r.bar0 + r.barMax * b.importance) * cos}
                y2={cy + (r.bar0 + r.barMax * b.importance) * sin}
                strokeOpacity={0.55}
                strokeWidth={5}
                strokeLinecap="round"
              />
            </g>
          );
        })}
      </svg>
      <div className="go-core" style={{ left: cx, top: cy, width: 2 * r.core, height: 2 * r.core }} aria-hidden="true">
        <strong>{t.you}</strong>
        <span>{t.ring.center}</span>
      </div>
      {chips.map(({ s, x, y }) => {
        return (
          <span key={s.group} className="go-cat" style={{ left: x, top: y, '--c': THEME.groups[s.group].color } as CSSProperties} aria-hidden="true">
            {t.types[s.group]} <span className="go-count">{s.count}</span>
          </span>
        );
      })}
      <ul className="go-beads" aria-label={t.ring.label}>
        {ring.beads.map((b) => {
          const left = Math.cos((b.angle * Math.PI) / 180) < 0;
          const c = THEME.groups[b.group];
          const on = b.slot === sel?.slot;
          const name = labelText(store.node(b.slot), thisYear);
          const size = Math.round(9 + 9 * b.importance) + (on ? 4 : 0);
          return (
            <li key={b.slot}>
              <span className="go-label-arm" style={{ left: b.x, top: b.y, transform: `rotate(${left ? b.angle + 180 : b.angle}deg)` }} aria-hidden="true">
                <span className={`go-label plain${on ? ' is-on' : b.importance > 0.6 ? ' is-strong' : ''}`} dir="auto" style={left ? { right: 14 } : { left: 14 }}>
                  {name}
                </span>
              </span>
              <button
                type="button"
                className="go-bead"
                aria-current={on || undefined}
                aria-label={fmt(t.ring.bead, { name, group: t.types[b.group] })}
                style={{ left: b.x, top: b.y, width: size, height: size, '--c': c.color, '--deep': c.deep } as CSSProperties}
                onPointerEnter={() => setHot(b.slot)}
                onFocus={() => setHot(b.slot)}
                onClick={() => p.onPick(store.node(b.slot).id)}
              />
            </li>
          );
        })}
      </ul>
      <section className="go-legend g-card" style={{ left: area.x, top: area.y + area.h, transform: 'translateY(-100%)' }} aria-label={t.ring.legend}>
        <h3>{t.ring.legend}</h3>
        {ring.sectors.length === 0 && <p className="go-muted">{t.ring.none}</p>}
        {ring.sectors.map((s) => (
          <p key={s.group} className="go-legend-row" style={{ '--c': THEME.groups[s.group].color } as CSSProperties}>
            <span className="go-dot" aria-hidden="true" />
            <span className="go-legend-name">{t.types[s.group]}</span>
            <span className="go-count">{s.shown < s.count ? fmt(t.ring.shownOf, { shown: s.shown, n: s.count }) : s.count}</span>
          </p>
        ))}
        <p className="go-muted">{t.ring.bars}</p>
      </section>
      {sel && facts && (
        <aside className="go-panel g-card" style={{ left: panel.x, top: panel.y, width: panel.w, maxHeight: panel.h }} aria-label={t.ring.card}>
          <header className="go-panel-head" style={{ '--c': THEME.groups[sel.group].color, '--deep': THEME.groups[sel.group].deep } as CSSProperties}>
            <span className="g-orb" aria-hidden="true" />
            <div>
              <h2 className="plain" dir="auto">{labelText(store.node(sel.slot), thisYear)}</h2>
              <p>{facts.kind}</p>
            </div>
          </header>
          <dl className="go-stats">
            <div>
              <dt>{t.ring.memories}</dt>
              <dd>{facts.memories}</dd>
            </div>
            <div>
              <dt>{t.ring.links}</dt>
              <dd>{facts.links}</dd>
            </div>
            <div>
              <dt>{t.ring.last}</dt>
              <dd>{facts.last}</dd>
            </div>
          </dl>
          {facts.recent.length > 0 && (
            <>
              <h3>{t.ring.recent}</h3>
              <ul className="go-recent">
                {facts.recent.map((m) => (
                  <li key={m.id}>
                    <span className="go-date">{dayShort.format(m.firstAt)}</span>
                    <span className="plain" dir="auto">{labelText(m, thisYear)}</span>
                  </li>
                ))}
              </ul>
            </>
          )}
          <button type="button" className="g-btn g-btn-primary go-open" onClick={() => p.onPick(store.node(sel.slot).id)}>
            {t.ring.open}
          </button>
          <button type="button" className="g-btn" onClick={() => p.onAsk(store.node(sel.slot).id)}>
            {t.ask.button}
          </button>
          {selTarget && (
            <div className="go-forget">
              <Button variant="destructive" onClick={() => p.onForget(selTarget, store.node(sel.slot).id)}>
                {t.ring.forget}
              </Button>
            </div>
          )}
        </aside>
      )}
    </div>
  );
}
