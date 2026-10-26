import { useEffect, useMemo, useState, type CSSProperties } from 'react';
import fr from '../../i18n/fr.json';
import { fmt } from '../../i18n/format';
import type { Area } from '../constellation';
import { defaultCard, fanOf } from '../faisceau';
import { groupOfType, type TypeGroup } from '../groups';
import { labelText } from '../labels';
import type { NavContext } from '../nav';
import type { GraphStore } from '../store';
import { THEME } from '../theme';

const t = fr.graph;
const dayShort = new Intl.DateTimeFormat('fr-FR', { day: 'numeric', month: 'short' });
const since = new Intl.DateTimeFormat('fr-FR', { month: 'long', year: 'numeric' });
const CARD_W = 200;

export interface FaisceauProps {
  store: GraphStore;
  version: number;
  ctx: NavContext;
  focusId: string;
  /** The focus's name (the breadcrumb's last crumb). */
  title: string;
  area: Area;
  preview: string | null;
  onPreview: (id: string) => void;
  onGroup?: (g: TypeGroup | null) => void;
}

/** What kind of thing the focus is: « personne », « Conversation », « Résumé du jour », « Journée », « Mois ». */
function kindOf(store: GraphStore, id: string): string {
  const s = store.slotOf(id);
  if (s === undefined) return t.fan.day;
  const n = store.node(s);
  if (n.kind === 'month') return t.fan.month;
  if (n.kind === 'entity') return (fr.memory.kinds as Record<string, string>)[n.subkind] ?? '';
  if (n.kind === 'episode') return (t.sources as Record<string, string>)[n.subkind] ?? '';
  return (t.summaryKinds as Record<string, string>)[n.subkind] ?? '';
}

/**
 * B, the fan of one focus: its orb on the left, a glass card per category of what it is linked to (with how
 * many), and the open card fanned out to its list; an item shows in the side panel, from where it can become
 * the focus in turn.
 */
export function Faisceau(p: FaisceauProps) {
  const { store, version, ctx, focusId, area } = p;
  const cards = useMemo(() => fanOf(store, ctx, focusId), [store, version, ctx, focusId]);
  const [open, setOpen] = useState<TypeGroup | null>(null);
  const [page, setPage] = useState(0);
  useEffect(() => {
    setOpen(null);
    setPage(0);
  }, [focusId]);
  const active = cards.find((c) => c.group === open) ?? cards.find((c) => c.group === defaultCard(cards));
  const onGroup = p.onGroup;
  useEffect(() => onGroup?.(active?.group ?? null), [active?.group, onGroup]);

  const slot = store.slotOf(focusId);
  const node = slot === undefined ? null : store.node(slot);
  const group: TypeGroup = slot === undefined ? 'summaries' : groupOfType(store.buffers.typeIndex[slot]!);
  const total = cards.reduce((a, c) => a + c.ids.length, 0);
  const thisYear = new Date().getFullYear();

  const s = Math.max(0.7, Math.min(1, area.h / 720));
  const orbR = 70 * s;
  const ox = area.x + orbR + 56;
  const oy = area.y + area.h / 2 - 24 * s;
  const n = cards.length;
  const spacing = n ? Math.min(112 * s, (area.h - 24) / n) : 0;
  const cardH = Math.min(72, spacing - 10);
  const x0 = ox + orbR + 110 * s;
  const cardAt = (i: number) => {
    const off = i - (n - 1) / 2;
    return { x: x0 - Math.abs(off) * 34 * (spacing / 112), y: oy + off * spacing - cardH / 2 };
  };

  const rowH = 50 * s;
  const ix = x0 + CARD_W + 80 * s;
  const iw = Math.max(160, Math.min(260, area.x + area.w - ix - 8));
  const fit = Math.max(2, Math.floor((area.h - 16) / rowH));
  const ids = active?.ids ?? [];
  const paged = ids.length > fit;
  const per = paged ? fit - 1 : fit;
  const from = paged ? (page * per) % ids.length : 0;
  const items = ids.slice(from, from + per);
  const rows = items.length + (paged ? 1 : 0);
  const rowY = (i: number) => area.y + (area.h - rows * rowH) / 2 + i * rowH + rowH / 2;
  const ai = cards.findIndex((c) => c === active);
  const a = ai >= 0 ? cardAt(ai) : null;

  return (
    <div className="gf-view">
      <svg className="gf-svg" aria-hidden="true">
        <circle cx={ox} cy={oy} r={orbR * 1.48} className="gf-halo" style={{ stroke: THEME.groups[group].color }} />
        <circle cx={ox} cy={oy} r={orbR * 1.74} className="go-ring" />
        {cards.map((c, i) => {
          const { x, y } = cardAt(i);
          const ty = y + cardH / 2;
          return <path key={c.group} d={`M${ox + orbR} ${oy} C ${ox + orbR + 90} ${oy}, ${x - 90} ${ty}, ${x} ${ty}`} className={c === active ? 'gf-link is-on' : 'gf-link'} />;
        })}
        {a &&
          items.map((id, i) => {
            const sx = a.x + CARD_W;
            const sy = a.y + cardH / 2;
            const y = rowY(i);
            return <path key={id} d={`M${sx} ${sy} C ${sx + 50} ${sy}, ${ix - 50} ${y}, ${ix} ${y}`} className={id === p.preview ? 'gf-item-link is-on' : 'gf-item-link'} />;
          })}
      </svg>
      <div className="gf-orb" style={{ left: ox, top: oy, width: 2 * orbR, height: 2 * orbR, '--c': THEME.groups[group].color, '--deep': THEME.groups[group].deep } as CSSProperties} aria-hidden="true">
        <span className="g-orb" />
      </div>
      <div className="gf-title" style={{ left: ox, top: oy + orbR + 18 }}>
        <h2 className="plain" dir="auto">{p.title}</h2>
        <p>
          {[kindOf(store, focusId), fmt(total > 1 ? t.fan.links : t.fan.link, { n: total }), node && node.kind !== 'month' ? fmt(t.fan.since, { date: since.format(node.firstAt) }) : null]
            .filter(Boolean)
            .join(' · ')
            .replace(/^./, (c) => c.toLocaleUpperCase('fr-FR'))}
        </p>
      </div>
      {n === 0 && (
        <p className="gf-empty" style={{ left: x0, top: oy }}>
          {t.fan.none}
        </p>
      )}
      <div role="group" aria-label={t.fan.cards}>
        {cards.map((c, i) => {
          const { x, y } = cardAt(i);
          return (
            <button
              key={c.group}
              type="button"
              className="gf-card"
              aria-pressed={c === active}
              style={{ left: x, top: y, width: CARD_W, height: cardH, '--c': THEME.groups[c.group].color } as CSSProperties}
              onClick={() => {
                setOpen(c.group);
                setPage(0);
              }}
            >
              <span className="gf-count">{c.ids.length}</span>
              <span className="gf-card-label">{t.types[c.group]}</span>
            </button>
          );
        })}
      </div>
      {active && (
        <ul className="gf-items" aria-label={t.types[active.group]}>
          {items.map((id, i) => {
            const s2 = store.slotOf(id)!;
            const it = store.node(s2);
            return (
              <li key={id} style={{ left: ix, top: rowY(i), width: iw, height: rowH - 10 }}>
                <button type="button" className="gf-item" aria-current={id === p.preview || undefined} onClick={() => p.onPreview(id)}>
                  <span className="gf-dot" style={{ '--c': THEME.groups[active.group].color } as CSSProperties} aria-hidden="true" />
                  <span className="gf-item-text plain" dir="auto">
                    {labelText(it, thisYear)}
                  </span>
                  <span className="gf-date">{dayShort.format(it.lastAt)}</span>
                </button>
              </li>
            );
          })}
          {paged && (
            <li style={{ left: ix, top: rowY(items.length), width: iw, height: rowH - 10 }}>
              <button type="button" className="gf-item gf-more" onClick={() => setPage((x) => x + 1)}>
                {fmt(t.fan.more, { n: ids.length })}
              </button>
            </li>
          )}
        </ul>
      )}
    </div>
  );
}
