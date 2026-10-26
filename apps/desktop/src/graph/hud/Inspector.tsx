import { ENTITY_KINDS, type EntityKind, type EntityRecord, type EpisodeRecord, type FactRecord, type ForgetTarget, type MergeCandidate, type SummaryRecord } from '@ifa/protocol';
import { useEffect, useState, type CSSProperties, type ReactNode } from 'react';
import fr from '../../i18n/fr.json';
import { fmt } from '../../i18n/format';
import { dateInputValue, factPatch, forgetConfirmText, formatMinutes, parseDateInput } from '../../memory/memoryLogic';
import { Button } from '../../ui/Button';
import { ConfirmDialog } from '../../ui/ConfirmDialog';
import type { Focus, NavAction, NavContext, NavState } from '../nav';
import type { GraphStore } from '../store';
import { TEXT_MAX, displayText } from '../text';
import {
  dayModel,
  editableFields,
  entityPatch,
  episodePatch,
  forgetCounts,
  forgetTarget,
  nodeModel,
  periodModel,
  type Badge,
  type DayModel,
  type FactItem,
  type MemoryGetResult,
  type Moment,
  type Named,
  type NodeModel,
  type PeriodModel,
} from './inspectorLogic';

const t = fr.graph;
const m = fr.memory;
const DATE = /^\d{4}-\d{2}-\d{2}$/;

/** A memory command through the core's gate (GraphView's: a locked memory throws and shows the lock screen). */
export type Call = <T>(cmd: string, params?: Record<string, unknown>) => Promise<T>;

export interface InspectorProps {
  nav: NavState;
  ctx: NavContext;
  store: GraphStore;
  timeZone: string;
  call: Call;
  dispatch: (a: NavAction) => void;
  /** Flies to an item, looking it up first when it is not loaded. */
  onPick: (id: string) => void;
  /** Bumped when a memory change may concern what the panel shows: it fetches again. */
  refresh?: number;
  /** Deleted for good: drop it from the store and the navigation at once (graph id, or a fact id). */
  onDeleted: (target: ForgetTarget, id: string) => void;
  onFail: (e: unknown) => void;
  /** Shows this instead of the navigation's focus (an item picked in the fan). */
  focus?: Focus;
  /** An extra action at the foot of the panel (« Centrer sur cet élément »). */
  action?: ReactNode;
  style?: CSSProperties;
}

type Loaded =
  | { level: 'day'; model: DayModel; summaryId: string | null }
  | { level: 'period'; model: PeriodModel; summaryId: string | null }
  | { level: 'node'; model: NodeModel; detail: MemoryGetResult; merges: MergeCandidate[] };

const raw = (id: string) => id.slice(id.indexOf(':') + 1);
const kindOf = (id: string) => id.slice(0, id.indexOf(':'));

/** Local midnights `[from, to)` of a `YYYY-MM-DD` (the machine's zone, as the graph's days). */
function dayRange(key: string): { from: number; to: number } {
  const [y, mo, d] = key.split('-').map(Number) as [number, number, number];
  return { from: new Date(y, mo - 1, d).getTime(), to: new Date(y, mo - 1, d + 1).getTime() };
}

/** The day key of a day focus (a day summary's label, or the key itself). */
function dayKeyOfFocus(id: string, store: GraphStore): string | null {
  if (DATE.test(id)) return id;
  const s = store.slotOf(id);
  const n = s === undefined ? undefined : store.node(s);
  return n && DATE.test(n.label) ? n.label : null;
}

/** Entities mentioned by the loaded moments `episodeIds`, with how often (from the store). */
function mentioned(store: GraphStore, episodeIds: string[]): { id: string; name: string; kind: EntityKind; mentions: number }[] {
  const counts = new Map<number, number>();
  for (const id of episodeIds) {
    const s = store.slotOf(id);
    if (s === undefined) continue;
    for (const n of store.neighbours(s)) if (store.node(n).kind === 'entity') counts.set(n, (counts.get(n) ?? 0) + 1);
  }
  return [...counts].map(([s, mentions]) => {
    const n = store.node(s);
    return { id: n.id, name: n.label, kind: (n.kind === 'entity' ? n.subkind : 'other') as EntityKind, mentions };
  });
}

/** The moments of a day focus, or of every day of a week or month, as loaded in the navigation. */
function momentsUnder(ctx: NavContext, id: string, depth: number): string[] {
  const kids = ctx.childrenOf(id);
  return depth === 0 ? kids.map((k) => k.id) : kids.flatMap((k) => momentsUnder(ctx, k.id, depth - 1));
}

async function load(p: InspectorProps, focus: { level: string; id: string }): Promise<Loaded | null> {
  const { store, ctx, call, timeZone } = p;
  if (focus.level === 'day') {
    const key = dayKeyOfFocus(focus.id, store);
    if (!key) return null;
    if (!DATE.test(focus.id)) {
      const d = await call<MemoryGetResult>('memory_get', { kind: 'summary', id: raw(focus.id) });
      const summary = d.record.kind === 'summary' ? d.record : null;
      return { level: 'day', summaryId: focus.id, model: dayModel({ key, summary, episodes: d.episodes, entities: d.entities }, timeZone) };
    }
    const r = await call<{ items: EpisodeRecord[] }>('memory_list', { kind: 'episode', ...dayRange(key), limit: 200 });
    const entities = mentioned(store, momentsUnder(ctx, focus.id, 0)).map(
      (e): EntityRecord => ({ kind: 'entity', id: raw(e.id), entityKind: e.kind, name: e.name, aliases: [], firstSeenAt: 0, lastSeenAt: 0, mentionCount: e.mentions, importance: 0, effectiveImportance: 0, pinned: false, localOnly: false }),
    );
    return { level: 'day', summaryId: null, model: dayModel({ key, summary: null, episodes: r.items, entities }, timeZone) };
  }
  if (focus.level === 'period') {
    const s = store.slotOf(focus.id);
    const n = s === undefined ? undefined : store.node(s);
    if (!n) return null;
    const days = ctx.childrenOf(focus.id).flatMap((d) => {
      const key = dayKeyOfFocus(d.id, store);
      return key ? [{ id: d.id, key }] : [];
    });
    if (n.kind === 'month') {
      const r = await call<{ items: SummaryRecord[] }>('memory_list', { kind: 'summary', from: n.firstAt, to: n.lastAt + 1, limit: 100 });
      const weeks = r.items.filter((w) => n.weeks.includes(`summary:${w.id}`));
      return { level: 'period', summaryId: null, model: periodModel({ kind: 'month', start: n.label, summary: null, weeks }, { days: [], entities: mentioned(store, momentsUnder(ctx, focus.id, 2)) }) };
    }
    const d = await call<MemoryGetResult>('memory_get', { kind: 'summary', id: raw(focus.id) });
    const summary = d.record.kind === 'summary' ? d.record : null;
    const start = summary?.periodStart ?? n.label;
    return { level: 'period', summaryId: focus.id, model: periodModel({ kind: 'week', start, summary, weeks: [] }, { days, entities: mentioned(store, momentsUnder(ctx, focus.id, 1)) }) };
  }
  const kind = kindOf(focus.id);
  if (kind !== 'entity' && kind !== 'episode' && kind !== 'summary') return null;
  const detail = await call<MemoryGetResult>('memory_get', { kind, id: raw(focus.id) });
  const merges =
    kind === 'entity'
      ? (await call<{ candidates: MergeCandidate[] }>('memory_merges')).candidates.filter((c) => c.a.id === raw(focus.id) || c.b.id === raw(focus.id))
      : [];
  return { level: 'node', model: nodeModel(detail, timeZone), detail, merges };
}

function BadgeList({ badges }: { badges: Badge[] }) {
  if (badges.length === 0) return null;
  const text = { pinned: m.pinned, localOnly: m.localOnly, external: t.external };
  return (
    <span className="gi-badges">
      {badges.map((b) => (
        <span key={b} className={`gi-badge gi-badge-${b}`}>
          {text[b]}
        </span>
      ))}
    </span>
  );
}

type Pick = InspectorProps['onPick'];

/** A listed item: a button that flies to it. */
function Item({ id, children, pick, sub }: { id: string; children: ReactNode; pick: Pick; sub?: string }) {
  return (
    <li>
      <button type="button" className="gi-item" onClick={() => pick(id)}>
        {sub !== undefined && <span className="gi-time">{sub}</span>}
        <span className="plain" dir="auto">
          {children}
        </span>
      </button>
    </li>
  );
}

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="gi-section">
      <h3>{title}</h3>
      {children}
    </section>
  );
}

function MomentList({ items, pick }: { items: Moment[]; pick: Pick }) {
  return (
    <ul className="gi-list">
      {items.map((x) => (
        <Item key={x.id} id={x.id} sub={x.time} pick={pick}>
          {x.title}
        </Item>
      ))}
    </ul>
  );
}

function Names({ title, items, pick }: { title: string; items: Named[]; pick: Pick }) {
  if (items.length === 0) return null;
  return (
    <Section title={title}>
      <ul className="gi-chips">
        {items.map((x) => (
          <Item key={x.id} id={x.id} pick={pick}>
            {x.name}
          </Item>
        ))}
      </ul>
    </Section>
  );
}

function Prose({ text }: { text: string }) {
  return (
    <p className="gi-prose plain" dir="auto">
      {text}
    </p>
  );
}

/** « Modifier » of an entity or an episode: only the changed fields are sent. */
function NodeEdit({ detail, call, onDone, onFail }: { detail: MemoryGetResult; call: Call; onDone: () => void; onFail: (e: unknown) => void }) {
  const r = detail.record;
  const [form, setForm] = useState(() =>
    r.kind === 'entity'
      ? { name: r.name, kind: r.entityKind, aliases: r.aliases.join(', '), title: '', importance: 0 }
      : r.kind === 'episode'
        ? { name: '', kind: 'other' as EntityKind, aliases: '', title: r.title, importance: r.importance }
        : null,
  );
  if (!form) return null;
  const fields = editableFields(r.kind);
  const save = async () => {
    const patch = r.kind === 'entity' ? entityPatch(r, form) : r.kind === 'episode' ? episodePatch(r, form) : null;
    try {
      if (patch) await call('memory_update', patch);
      onDone();
    } catch (e) {
      onFail(e);
    }
  };
  return (
    <form
      className="gi-edit"
      onSubmit={(e) => {
        e.preventDefault();
        void save();
      }}
    >
      {fields.includes('name') && (
        <label className="gi-field">
          {t.fields.name}
          <input value={form.name} maxLength={120} onChange={(e) => setForm({ ...form, name: e.target.value })} />
        </label>
      )}
      {fields.includes('kind') && (
        <label className="gi-field">
          {t.fields.kind}
          <select value={form.kind} onChange={(e) => setForm({ ...form, kind: e.target.value as EntityKind })}>
            {ENTITY_KINDS.map((k) => (
              <option key={k} value={k}>
                {m.kinds[k]}
              </option>
            ))}
          </select>
        </label>
      )}
      {fields.includes('aliases') && (
        <label className="gi-field">
          {t.fields.aliases}
          <input value={form.aliases} maxLength={2_000} onChange={(e) => setForm({ ...form, aliases: e.target.value })} />
        </label>
      )}
      {fields.includes('title') && (
        <label className="gi-field">
          {t.fields.title}
          <input value={form.title} maxLength={120} onChange={(e) => setForm({ ...form, title: e.target.value })} />
        </label>
      )}
      {fields.includes('importance') && (
        <label className="gi-field">
          {t.fields.importance}
          <input type="range" min={0} max={1} step={0.05} value={form.importance} onChange={(e) => setForm({ ...form, importance: Number(e.target.value) })} />
        </label>
      )}
      <div className="gi-actions">
        <button type="button" className="gi-btn" onClick={onDone}>
          {m.cancel}
        </button>
        <button type="submit" className="gi-btn gi-btn-primary">
          {m.save}
        </button>
      </div>
    </form>
  );
}

function FactRow({ f, call, ask, onChanged, onFail }: { f: FactItem; call: Call; ask: (target: ForgetTarget, id: string) => void; onChanged: () => void; onFail: (e: unknown) => void }) {
  const [form, setForm] = useState<{ statement: string; from: string; to: string } | null>(null);
  const r: FactRecord = f.record;
  const save = async () => {
    if (!form) return;
    const patch = factPatch(r, { statement: form.statement, validFrom: parseDateInput(form.from), validTo: parseDateInput(form.to) });
    try {
      if (patch) await call('memory_update', patch);
      setForm(null);
      onChanged();
    } catch (e) {
      onFail(e);
    }
  };
  if (form)
    return (
      <li className="gi-fact">
        <form
          className="gi-edit"
          onSubmit={(e) => {
            e.preventDefault();
            void save();
          }}
        >
          <label className="gi-field">
            {m.statement}
            <input value={form.statement} maxLength={300} onChange={(e) => setForm({ ...form, statement: e.target.value })} />
          </label>
          <div className="gi-row">
            <label className="gi-field">
              {m.validFrom}
              <input type="date" value={form.from} onChange={(e) => setForm({ ...form, from: e.target.value })} />
            </label>
            <label className="gi-field">
              {m.validTo}
              <input type="date" value={form.to} onChange={(e) => setForm({ ...form, to: e.target.value })} />
            </label>
          </div>
          <div className="gi-actions">
            <button type="button" className="gi-btn" onClick={() => setForm(null)}>
              {m.cancel}
            </button>
            <button type="submit" className="gi-btn gi-btn-primary">
              {m.save}
            </button>
          </div>
        </form>
      </li>
    );
  const target = forgetTarget({ kind: 'fact', id: f.id });
  return (
    <li className="gi-fact">
      <span className="plain" dir="auto">
        {f.statement}
      </span>
      <span className="gi-meta">
        {[f.validity, f.confidence].filter(Boolean).join(' · ')}
        <BadgeList badges={f.badges} />
      </span>
      <span className="gi-actions gi-actions-inline">
        <button type="button" className="gi-link" onClick={() => setForm({ statement: r.statement, from: dateInputValue(r.validFrom), to: dateInputValue(r.validTo) })}>
          {m.edit}
        </button>
        <button type="button" className="gi-link" onClick={() => void call('memory_pin', { kind: 'fact', id: r.id, pinned: !r.pinned }).then(onChanged, onFail)}>
          {r.pinned ? m.unpin : m.pin}
        </button>
        {target && (
          <Button variant="destructive" size="small" onClick={() => ask(target, r.id)}>
            {m.delete}
          </Button>
        )}
      </span>
    </li>
  );
}

/** What happened: the glass panel for the focused day, week, month or node. */
export function Inspector(p: InspectorProps) {
  const focus = p.focus ?? p.nav.stack[p.nav.stack.length - 1]!;
  const focusId = focus.level === 'overview' ? null : focus.id;
  const [loaded, setLoaded] = useState<{ id: string; data: Loaded | null } | null>(null);
  const [reload, setReload] = useState(0);
  const [editing, setEditing] = useState(false);
  const [confirm, setConfirm] = useState<{ target: ForgetTarget; id: string } | null>(null);

  useEffect(() => {
    if (focusId === null || focus.level === 'overview') return;
    let live = true;
    setEditing(false);
    load(p, focus)
      .then((data) => live && setLoaded({ id: focusId, data }))
      .catch((e) => live && p.onFail(e));
    return () => {
      live = false;
    };
    // The focus and explicit reloads drive fetching; the store's later pages do not refetch the panel.
  }, [focusId, focus.level, reload, p.refresh]);

  if (focusId === null) return null;
  const data = loaded?.id === focusId ? loaded.data : undefined;
  const refresh = () => setReload((n) => n + 1);
  const ask = (target: ForgetTarget, id: string) => setConfirm({ target, id });
  const close = <button type="button" className="gi-close" aria-label={t.close} onClick={() => p.dispatch({ type: 'closeInspector' })}>×</button>;

  let content: ReactNode = <p className="gi-muted">{t.loading}</p>;
  let deleteOf: { target: ForgetTarget; id: string } | null = null;
  if (data === null) content = null;
  else if (data?.level === 'day') {
    const d = data.model;
    content = (
      <>
        <header className="gi-head">
          <p className="gi-kicker">{t.inspector}</p>
          <h2 className="plain" dir="auto">{d.title}</h2>
          {d.stats && (
            <p className="gi-meta">
              {fmt(t.stats, { conversations: d.stats.conversations, facts: d.stats.newFacts, time: formatMinutes(d.stats.activity) })}
            </p>
          )}
        </header>
        {d.summary ? <Prose text={d.summary} /> : <p className="gi-muted">{t.noSummary}</p>}
        <Section title={t.moments}>{d.moments.length ? <MomentList items={d.moments} pick={p.onPick} /> : <p className="gi-muted">{t.noMoments}</p>}</Section>
        <Names title={t.people} items={d.people} pick={p.onPick} />
        <Names title={t.topics} items={d.topics} pick={p.onPick} />
      </>
    );
    if (data.summaryId) deleteOf = { target: forgetTarget({ kind: 'summary', id: data.summaryId })!, id: data.summaryId };
  } else if (data?.level === 'period') {
    const d = data.model;
    content = (
      <>
        <header className="gi-head">
          <p className="gi-kicker">{t.inspector}</p>
          <h2 className="plain" dir="auto">{d.title}</h2>
        </header>
        {d.summary && <Prose text={d.summary} />}
        {d.weeks.length > 0 && (
          <Section title={t.weeks}>
            <ul className="gi-list">
              {d.weeks.map((w) => (
                <li key={w.id}>
                  <button type="button" className="gi-item gi-item-block" onClick={() => p.onPick(w.id)}>
                    <strong className="plain" dir="auto">{w.title}</strong>
                    <span className="plain gi-muted" dir="auto">{displayText(w.summary, 280)}</span>
                  </button>
                </li>
              ))}
            </ul>
          </Section>
        )}
        {d.days.length > 0 && (
          <Section title={t.days}>
            <ul className="gi-list">
              {d.days.map((x) => (
                <Item key={x.id} id={x.id} pick={p.onPick}>
                  {x.title}
                </Item>
              ))}
            </ul>
          </Section>
        )}
        <Names title={t.people} items={d.people} pick={p.onPick} />
        <Names title={t.topics} items={d.topics} pick={p.onPick} />
      </>
    );
    if (data.summaryId) deleteOf = { target: forgetTarget({ kind: 'summary', id: data.summaryId })!, id: data.summaryId };
  } else if (data?.level === 'node') {
    const d = data.model;
    const r = data.detail.record;
    const pinnable = r.kind !== 'summary' && 'pinned' in r;
    const target = forgetTarget({ kind: r.kind, id: focusId });
    if (target) deleteOf = { target, id: focusId };
    content = (
      <>
        <header className="gi-head">
          <p className="gi-kicker">
            {d.kindLabel}
            {d.dates && <span className="gi-dates"> · {d.dates}</span>}
          </p>
          <h2 className="plain" dir="auto">{d.title}</h2>
          <BadgeList badges={d.badges} />
        </header>
        {editing ? (
          <NodeEdit
            detail={data.detail}
            call={p.call}
            onFail={p.onFail}
            onDone={() => {
              setEditing(false);
              refresh();
            }}
          />
        ) : (
          d.body && <Prose text={d.body} />
        )}
        {data.merges.map((c) => {
          const other = c.a.id === r.id ? c.b : c.a;
          const name = displayText(other.name, TEXT_MAX.label);
          const decide = (decision: 'merge' | 'reject') => void p.call('memory_merge', { candidateId: c.id, decision }).then(refresh, p.onFail);
          return (
            <div key={c.id} className="gi-merge">
              <p className="plain" dir="auto">{fmt(t.mergeAsk, { name })}</p>
              <div className="gi-actions">
                <button type="button" className="gi-btn" onClick={() => decide('merge')}>
                  <span className="plain" dir="auto">{fmt(t.mergeWith, { name })}</span>
                </button>
                <button type="button" className="gi-btn" onClick={() => decide('reject')}>
                  {t.notSame}
                </button>
              </div>
            </div>
          );
        })}
        {d.facts.length > 0 && (
          <Section title={t.facts}>
            <ul className="gi-list">
              {d.facts.map((f) => (
                <FactRow key={f.id} f={f} call={p.call} ask={ask} onChanged={refresh} onFail={p.onFail} />
              ))}
            </ul>
          </Section>
        )}
        {d.momentsByDay.map((day) => (
          <Section key={day.key} title={day.title}>
            <MomentList items={day.moments} pick={p.onPick} />
          </Section>
        ))}
        {d.related.length > 0 && (
          <Section title={t.related}>
            <ul className="gi-chips">
              {d.related.map((x) => (
                <Item key={x.id} id={x.id} pick={p.onPick}>
                  {x.label}
                </Item>
              ))}
            </ul>
          </Section>
        )}
        {!editing && (
          <div className="gi-actions gi-foot">
            {editableFields(r.kind).length > 0 && (
              <button type="button" className="gi-btn" onClick={() => setEditing(true)}>
                {m.edit}
              </button>
            )}
            {pinnable && (
              <button type="button" className="gi-btn" onClick={() => void p.call('memory_pin', { kind: r.kind, id: r.id, pinned: !r.pinned }).then(refresh, p.onFail)}>
                {r.pinned ? m.unpin : m.pin}
              </button>
            )}
          </div>
        )}
      </>
    );
  }

  return (
    <>
      <aside className="graph-inspector" style={p.style} aria-label={t.inspector} inert={!!confirm}>
        {close}
        <div className="gi-scroll">
          {content}
          {p.action && !editing && <div className="gi-actions gi-foot">{p.action}</div>}
          {deleteOf && !editing && (
            <div className="gi-actions gi-foot">
              <Button variant="destructive" onClick={() => setConfirm(deleteOf)}>
                {m.delete}
              </Button>
            </div>
          )}
        </div>
      </aside>
      {confirm && (
        <ConfirmDialog
          title={m.confirm.title}
          body={forgetConfirmText(forgetCounts(confirm.target))}
          confirmLabel={m.confirm.delete}
          destructive
          onCancel={() => setConfirm(null)}
          onConfirm={async () => {
            try {
              await p.call('memory_forget', { targets: [confirm.target] });
              setConfirm(null);
              p.onDeleted(confirm.target, confirm.id);
              refresh();
            } catch (e) {
              setConfirm(null);
              p.onFail(e);
            }
          }}
        />
      )}
    </>
  );
}
