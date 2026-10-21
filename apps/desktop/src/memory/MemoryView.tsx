import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import { listen } from '@tauri-apps/api/event';
import type {
  EntityRecord,
  EpisodeRecord,
  FactRecord,
  MemoryHit,
  MemoryItemKind,
  MemoryPressure,
  MemoryRecord,
  MergeCandidate,
  SummaryRecord,
} from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import {
  confidenceLabel,
  confirmDialogKey,
  createRelockTimer,
  dayHeading,
  dateInputValue,
  factPatch,
  forgetConfirmText,
  formatMinutes,
  groupByDay,
  localDayRanges,
  parseDateInput,
  periodDay,
  plain,
  pressureLines,
  validityLabel,
  type ForgetCounts,
} from './memoryLogic';

const t = fr.memory;
type Tab = keyof typeof t.tabs;
const TABS = Object.keys(t.tabs) as Tab[];
const TZ = Intl.DateTimeFormat().resolvedOptions().timeZone;
const ACTIVITY_DAYS = 14;
const SEARCH_DEBOUNCE_MS = 250;
/** The core's idle relock (`UNLOCK_WINDOW` in memory_cmd.rs). */
const UNLOCK_WINDOW_MS = 5 * 60_000;

class Locked extends Error {}

/** Set by the mounted MemoryView: each successful memory command extends its relock timer. */
let relockTimer: { touch: () => void } | null = null;

/** Memory command through the core's gate; a locked view (or a refused prompt) throws `Locked`. */
async function call<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  try {
    const r = await invoke<T>(cmd, args);
    relockTimer?.touch();
    return r;
  } catch (e) {
    if (e === 'locked' || e === 'refused') throw new Locked();
    throw e;
  }
}

const time = (ms: number) => new Intl.DateTimeFormat('fr-FR', { hour: '2-digit', minute: '2-digit' }).format(ms);
const date = (ms: number) => new Intl.DateTimeFormat('fr-FR', { dateStyle: 'medium' }).format(ms);

/** Memory text: always a text node, never markup, without characters that reorder or hide it. */
function Plain({ text, className }: { text: string; className?: string }) {
  return <span className={`mem-text ${className ?? ''}`} dir="auto">{plain(text)}</span>;
}

function LocalTag({ on }: { on: boolean }) {
  return on ? <span className="tag">{t.localOnly}</span> : null;
}

/** Storage pressure as the brain reports it (numbers only; text from i18n). */
export function PressureBanner() {
  const [p, setP] = useState<MemoryPressure | null>(null);
  useEffect(() => {
    let live = false;
    const un = listen<MemoryPressure>('memory-pressure', (e) => {
      live = true;
      setP(e.payload);
    });
    // The saved state first (the notice may predate this window); a live event wins.
    invoke<{ pressure: MemoryPressure | null }>('memory_stats')
      .then((s) => !live && setP(s.pressure))
      .catch(() => undefined);
    return () => void un.then((f) => f());
  }, []);
  if (!p) return null;
  return (
    <div className={`note ${p.state === 'relieved' ? '' : 'note-warn'}`} role="status">
      {pressureLines(p).map((l) => (
        <p key={l}>{l}</p>
      ))}
    </div>
  );
}

interface Confirm {
  text: string;
  run: () => Promise<void>;
}

/** Destructive confirmation: focus starts on « Annuler » and stays in the dialog (the window behind is inert). */
function ConfirmDialog({ confirm, onClose }: { confirm: Confirm; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  const del = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    // On the window: Escape works even when focus fell to the page body.
    const onKey = (e: KeyboardEvent) => {
      const action = confirmDialogKey(e.key, e.target === del.current);
      if (action) e.preventDefault();
      if (action === 'cancel') onClose();
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [onClose]);
  return (
    <div className="mem-overlay">
      <div className="mem-dialog" role="alertdialog" aria-modal="true" aria-labelledby="mem-confirm-title" aria-describedby="mem-confirm-text">
        <h3 id="mem-confirm-title">{t.confirm.title}</h3>
        <p id="mem-confirm-text">{confirm.text}</p>
        <div className="actions">
          <button type="button" className="btn" autoFocus onClick={onClose}>
            {t.confirm.cancel}
          </button>
          <button
            ref={del}
            type="button"
            className="btn btn-danger"
            disabled={busy}
            onClick={() => {
              setBusy(true);
              void confirm.run().finally(onClose);
            }}
          >
            {t.confirm.delete}
          </button>
        </div>
      </div>
    </div>
  );
}

interface Ctx {
  version: number;
  ask: (counts: ForgetCounts, run: () => Promise<void>) => void;
  fail: (e: unknown) => void;
}

function forget(targets: unknown[]) {
  return call('memory_forget', { params: { targets } });
}

function usePaged<T extends MemoryRecord>(kind: MemoryItemKind, extra: Record<string, unknown>, ctx: Ctx) {
  const [items, setItems] = useState<T[] | null>(null);
  const [next, setNext] = useState<string | null>(null);
  const key = JSON.stringify(extra);
  const load = useCallback(
    async (cursor?: string) => {
      try {
        const r = await call<{ items: T[]; next: string | null }>('memory_list', {
          params: { kind, limit: 100, ...JSON.parse(key), ...(cursor ? { cursor } : {}) },
        });
        setItems((cur) => (cursor ? [...(cur ?? []), ...r.items] : r.items));
        setNext(r.next);
      } catch (e) {
        ctx.fail(e);
      }
    },
    [kind, key, ctx.fail],
  );
  useEffect(() => void load(), [load, ctx.version]);
  return { items, more: next ? () => void load(next) : null };
}

function More({ more }: { more: (() => void) | null }) {
  return more ? (
    <div className="actions actions-start">
      <button type="button" className="btn" onClick={more}>
        {t.more}
      </button>
    </div>
  ) : null;
}

function PinButton({ kind, id, pinned, ctx }: { kind: MemoryItemKind; id: string; pinned: boolean; ctx: Ctx }) {
  return (
    <button type="button" className="link" onClick={() => void call('memory_pin', { params: { kind, id, pinned: !pinned } }).catch(ctx.fail)}>
      {pinned ? t.unpin : t.pin}
    </button>
  );
}

function DeleteButton({ onClick }: { onClick: () => void }) {
  return (
    <button type="button" className="link btn-danger" onClick={onClick}>
      {t.delete}
    </button>
  );
}

function EpisodeRow({ e, ctx }: { e: EpisodeRecord; ctx: Ctx }) {
  const [detail, setDetail] = useState<{ facts: FactRecord[]; entities: EntityRecord[] } | null>(null);
  const toggle = async () => {
    if (detail) return setDetail(null);
    try {
      setDetail(await call('memory_get', { params: { kind: 'episode', id: e.id } }));
    } catch (err) {
      ctx.fail(err);
    }
  };
  return (
    <li className="mem-row">
      <div className="mem-row-head">
        <span className="mem-time">{time(e.ts)}</span>
        <Plain text={e.title} className="mem-title" />
        {e.pinned && <span className="tag">{t.pinned}</span>}
        <LocalTag on={e.localOnly} />
        <span className="grow" />
        <button type="button" className="link" aria-expanded={!!detail} onClick={() => void toggle()}>
          {detail ? t.hide : t.details}
        </button>
        <PinButton kind="episode" id={e.id} pinned={e.pinned} ctx={ctx} />
        <DeleteButton onClick={() => ctx.ask({ episodes: 1 }, () => forget([{ kind: 'episode', id: e.id }]).then(() => undefined))} />
      </div>
      {detail && (
        <div className="mem-detail">
          <p>
            <Plain text={e.content} />
          </p>
          {detail.facts.length > 0 && (
            <ul>
              {detail.facts.map((f) => (
                <li key={f.id}>
                  <Plain text={f.statement} />
                </li>
              ))}
            </ul>
          )}
          {detail.entities.length > 0 && <p className="hint"><Plain text={detail.entities.map((x) => x.name).join(', ')} /></p>}
        </div>
      )}
    </li>
  );
}

function Journal({ ctx }: { ctx: Ctx }) {
  const { items, more } = usePaged<EpisodeRecord>('episode', {}, ctx);
  const { items: summaries } = usePaged<SummaryRecord>('summary', {}, ctx);
  if (!items) return null;
  if (items.length === 0) return <p className="hint">{t.empty}</p>;
  const daily = new Map((summaries ?? []).filter((s) => s.period === 'day').map((s) => [s.periodStart, s]));
  return (
    <>
      {groupByDay(items, TZ).map((g) => (
        <section key={g.day} className="group">
          <h3>{g.label}</h3>
          {daily.get(g.day) && (
            <p className="mem-summary">
              <span className="hint">{t.summaryOfDay} · </span>
              <Plain text={daily.get(g.day)!.content} />
            </p>
          )}
          <ul className="list">
            {g.items.map((e) => (
              <EpisodeRow key={e.id} e={e} ctx={ctx} />
            ))}
          </ul>
        </section>
      ))}
      <More more={more} />
    </>
  );
}

function FactRow({ f, ctx }: { f: FactRecord; ctx: Ctx }) {
  const [form, setForm] = useState<{ statement: string; from: string; to: string } | null>(null);
  const save = async () => {
    if (!form) return;
    const patch = factPatch(f, { statement: form.statement, validFrom: parseDateInput(form.from), validTo: parseDateInput(form.to) });
    try {
      if (patch) await call('memory_update', { params: patch });
      setForm(null);
    } catch (e) {
      ctx.fail(e);
    }
  };
  const validity = validityLabel(f, TZ);
  const n = f.sourceEpisodeIds.length;
  return (
    <li className="mem-row">
      {form ? (
        <div className="mem-edit">
          <label className="field grow">
            {t.statement}
            <input value={form.statement} maxLength={300} onChange={(e) => setForm({ ...form, statement: e.target.value })} />
          </label>
          <div className="inline-form">
            <label className="field">
              {t.validFrom}
              <input type="date" value={form.from} onChange={(e) => setForm({ ...form, from: e.target.value })} />
            </label>
            <label className="field">
              {t.validTo}
              <input type="date" value={form.to} onChange={(e) => setForm({ ...form, to: e.target.value })} />
            </label>
            <span className="grow" />
            <button type="button" className="btn" onClick={() => setForm(null)}>
              {t.cancel}
            </button>
            <button type="button" className="btn btn-primary" onClick={() => void save()}>
              {t.save}
            </button>
          </div>
        </div>
      ) : (
        <div className="mem-row-head">
          <Plain text={f.statement} className="mem-title" />
          <span className="tag">{confidenceLabel(f.confidence)}</span>
          {f.status === 'superseded' && <span className="tag">{t.superseded}</span>}
          {f.pinned && <span className="tag">{t.pinned}</span>}
          <LocalTag on={f.localOnly} />
          <span className="grow" />
          <button type="button" className="link" onClick={() => setForm({ statement: f.statement, from: dateInputValue(f.validFrom), to: dateInputValue(f.validTo) })}>
            {t.edit}
          </button>
          <PinButton kind="fact" id={f.id} pinned={f.pinned} ctx={ctx} />
          <DeleteButton onClick={() => ctx.ask({ facts: 1 }, () => forget([{ kind: 'fact', id: f.id }]).then(() => undefined))} />
        </div>
      )}
      <p className="hint">
        {[validity, n ? fmt(t.sources[n > 1 ? 1 : 0]!, { n }) : ''].filter(Boolean).join(' · ')}
      </p>
    </li>
  );
}

function Facts({ ctx }: { ctx: Ctx }) {
  const [history, setHistory] = useState(false);
  const { items, more } = usePaged<FactRecord>('fact', history ? { includeSuperseded: true } : {}, ctx);
  return (
    <>
      <label className="check">
        <input type="checkbox" checked={history} onChange={(e) => setHistory(e.target.checked)} />
        <span>{t.showHistory}</span>
      </label>
      {items && items.length === 0 && <p className="hint">{t.empty}</p>}
      <ul className="list">{items?.map((f) => <FactRow key={f.id} f={f} ctx={ctx} />)}</ul>
      <More more={more} />
    </>
  );
}

function Merges({ ctx }: { ctx: Ctx }) {
  const [candidates, setCandidates] = useState<MergeCandidate[]>([]);
  useEffect(() => {
    call<{ candidates: MergeCandidate[] }>('memory_merges')
      .then((r) => setCandidates(r.candidates))
      .catch(ctx.fail);
  }, [ctx.version, ctx.fail]);
  const decide = (id: number, decision: 'merge' | 'reject') =>
    void call('memory_merge', { params: { candidateId: id, decision } })
      .then(() => setCandidates((c) => c.filter((x) => x.id !== id)))
      .catch(ctx.fail);
  if (candidates.length === 0) return null;
  return (
    <section className="group">
      <h3>{t.merge.title}</h3>
      <ul className="list">
        {candidates.map((c) => (
          <li key={c.id} className="mem-row mem-row-head">
            <Plain text={`${c.a.name} · ${c.b.name}`} className="mem-title" />
            <span className="grow" />
            <button type="button" className="btn" onClick={() => decide(c.id, 'merge')}>
              {t.merge.merge}
            </button>
            <button type="button" className="btn" onClick={() => decide(c.id, 'reject')}>
              {t.merge.reject}
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}

function Entities({ ctx }: { ctx: Ctx }) {
  const { items, more } = usePaged<EntityRecord>('entity', {}, ctx);
  return (
    <>
      <Merges ctx={ctx} />
      {items && items.length === 0 && <p className="hint">{t.empty}</p>}
      <ul className="list">
        {items?.map((x) => (
          <li key={x.id} className="mem-row">
            <div className="mem-row-head">
              <Plain text={x.name} className="mem-title" />
              <span className="tag">{t.kinds[x.entityKind]}</span>
              {x.pinned && <span className="tag">{t.pinned}</span>}
              <LocalTag on={x.localOnly} />
              <span className="grow" />
              <PinButton kind="entity" id={x.id} pinned={x.pinned} ctx={ctx} />
              <DeleteButton onClick={() => ctx.ask({ entities: 1 }, () => forget([{ kind: 'entity', id: x.id }]).then(() => undefined))} />
            </div>
            {x.aliases.length > 0 && (
              <p className="hint">
                <Plain text={fmt(t.aliases, { aliases: x.aliases.join(', ') })} />
              </p>
            )}
          </li>
        ))}
      </ul>
      <More more={more} />
    </>
  );
}

interface DayTime {
  from: number;
  to: number;
  totalMinutes: number;
  apps: { app: string; bundleId: string; minutes: number }[];
}

function Activity({ ctx }: { ctx: Ctx }) {
  const [days, setDays] = useState<(DayTime & { day: string })[] | null>(null);
  useEffect(() => {
    const ranges = localDayRanges(new Date(), ACTIVITY_DAYS);
    call<{ days: DayTime[] }>('memory_screen_time', { params: { ranges: ranges.map(({ from, to }) => ({ from, to })) } })
      .then((r) => setDays(r.days.map((d, i) => ({ ...d, day: ranges[i]!.day }))))
      .catch(ctx.fail);
  }, [ctx.version, ctx.fail]);
  if (!days) return null;
  const shown = days.filter((d) => d.totalMinutes > 0);
  if (shown.length === 0) return <p className="hint">{t.activity.none}</p>;
  return (
    <>
      <p className="hint">
        <span className="tag tag-online">{t.localOnly}</span>
      </p>
      {shown.map((d) => (
        <section key={d.day} className="group">
          <div className="mem-row-head">
            <h3>{dayHeading(d.from, TZ)}</h3>
            <span className="hint">{fmt(t.activity.total, { time: formatMinutes(d.totalMinutes) })}</span>
            <span className="grow" />
            <DeleteButton
              onClick={() => ctx.ask({ activityDays: 1 }, () => forget([{ kind: 'activity', from: d.from, to: d.to }]).then(() => undefined))}
            />
          </div>
          <ul className="list mem-apps">
            {d.apps.map((a) => (
              <li key={`${a.bundleId}|${a.app}`} className="mem-row-head">
                <Plain text={a.app} className="mem-title" />
                <span className="grow" />
                <span className="hint">{formatMinutes(a.minutes)}</span>
              </li>
            ))}
          </ul>
        </section>
      ))}
    </>
  );
}

function Summaries({ ctx }: { ctx: Ctx }) {
  const { items, more } = usePaged<SummaryRecord>('summary', {}, ctx);
  if (items && items.length === 0) return <p className="hint">{t.empty}</p>;
  return (
    <>
      <ul className="list">
        {items?.map((s) => (
          <li key={s.id} className="mem-row">
            <div className="mem-row-head">
              <strong>{fmt(t.periods[s.period], { start: periodDay(s.periodStart), end: periodDay(s.periodEnd) })}</strong>
              <LocalTag on={s.localOnly} />
              <span className="grow" />
              <DeleteButton onClick={() => ctx.ask({ summaries: 1 }, () => forget([{ kind: 'summary', id: s.id }]).then(() => undefined))} />
            </div>
            <p>
              <Plain text={s.content} />
            </p>
          </li>
        ))}
      </ul>
      <More more={more} />
    </>
  );
}

function SearchResults({ query, ctx }: { query: string; ctx: Ctx }) {
  const [hits, setHits] = useState<MemoryHit[] | null>(null);
  useEffect(() => {
    let live = true;
    const id = setTimeout(() => {
      call<{ hits: MemoryHit[] }>('memory_search', { params: { query, limit: 50 } })
        .then((r) => live && setHits(r.hits))
        .catch(ctx.fail);
    }, SEARCH_DEBOUNCE_MS);
    return () => {
      live = false;
      clearTimeout(id);
    };
  }, [query, ctx.version, ctx.fail]);
  if (!hits) return null;
  if (hits.length === 0) return <p className="hint">{t.searchEmpty}</p>;
  return (
    <ul className="list">
      {hits.map((h) => (
        <li key={`${h.kind}:${h.id}`} className="mem-row">
          <div className="mem-row-head">
            <Plain text={h.text} className="mem-title" />
            <LocalTag on={h.localOnly} />
          </div>
          <p className="hint">{date(h.ts)}</p>
        </li>
      ))}
    </ul>
  );
}

function LockedScreen({ onUnlock }: { onUnlock: () => void }) {
  const [refused, setRefused] = useState(false);
  return (
    <div className="mem-locked">
      <h2>{t.locked.title}</h2>
      <p className="hint">{t.locked.hint}</p>
      <button
        type="button"
        className="btn btn-primary"
        onClick={() =>
          void invoke('memory_open')
            .then(onUnlock)
            .catch(() => setRefused(true))
        }
      >
        {t.locked.unlock}
      </button>
      {refused && <p className="note-error">{t.locked.refused}</p>}
    </div>
  );
}

/** The memory window (opened by « Ma mémoire » after the core's unlock). */
export function MemoryView() {
  const [tab, setTab] = useState<Tab>('journal');
  const [query, setQuery] = useState('');
  const [locked, setLocked] = useState(false);
  const [version, setVersion] = useState(0);
  const [confirm, setConfirm] = useState<Confirm | null>(null);
  const [notice, setNotice] = useState<{ text: string; error: boolean } | null>(null);
  const [withActivity, setWithActivity] = useState(false);
  const refresh = useRef<ReturnType<typeof setTimeout>>(undefined);

  useEffect(() => {
    const un = getCurrentWebviewWindow().listen('memory-changed', () => {
      clearTimeout(refresh.current);
      refresh.current = setTimeout(() => setVersion((v) => v + 1), 300);
    });
    return () => void un.then((f) => f());
  }, []);

  // Relocked: everything loaded goes (the tabs unmount with their data).
  const relock = useCallback(() => {
    setLocked(true);
    setQuery('');
    setConfirm(null);
    setNotice(null);
  }, []);

  useEffect(() => {
    const timer = createRelockTimer(UNLOCK_WINDOW_MS, relock);
    relockTimer = timer;
    timer.touch();
    const un = getCurrentWebviewWindow().listen('memory-locked', relock);
    return () => {
      timer.stop();
      relockTimer = null;
      void un.then((f) => f());
    };
  }, [relock]);

  const fail = useCallback(
    (e: unknown) => {
      if (e instanceof Locked) relock();
      else setNotice({ text: t.loadFailed, error: true });
    },
    [relock],
  );
  const ctx: Ctx = {
    version,
    fail,
    ask: (counts, run) =>
      setConfirm({
        text: forgetConfirmText(counts),
        run: () => run().then(() => setVersion((v) => v + 1)).catch(fail),
      }),
  };

  const closeConfirm = useCallback(() => setConfirm(null), []);

  const exportMemory = async () => {
    try {
      const r = await call<{ counts: Record<string, number> } | null>('memory_export', {
        includeActivity: withActivity,
        day: dateInputValue(Date.now()),
      });
      if (r) setNotice({ text: fmt(t.exported, r.counts), error: false });
    } catch (e) {
      if (e instanceof Locked) relock();
      else setNotice({ text: t.exportFailed, error: true });
    }
  };

  if (locked)
    return (
      <div className="memory">
        <LockedScreen
          onUnlock={() => {
            relockTimer?.touch();
            setLocked(false);
            setVersion((v) => v + 1);
          }}
        />
      </div>
    );

  return (
    <>
      <div className="memory" inert={!!confirm}>
        <header className="mem-toolbar">
          <input
            type="search"
            className="grow"
            placeholder={t.search}
            aria-label={t.search}
            value={query}
            maxLength={500}
            onChange={(e) => setQuery(e.target.value)}
          />
          <label className="check">
            <input type="checkbox" checked={withActivity} onChange={(e) => setWithActivity(e.target.checked)} />
            <span>{t.exportActivity}</span>
          </label>
          <button type="button" className="btn" onClick={() => void exportMemory()}>
            {t.export}
          </button>
          {/* Step 8 draws the graph (memory_graph). */}
          <button type="button" className="btn" disabled title={t.graphSoon}>
            {t.graph}
          </button>
        </header>
        <PressureBanner />
        {notice && (
          <p className={`note ${notice.error ? 'note-error' : ''}`} role="status">
            {notice.text}
          </p>
        )}
        {query.trim() ? (
          <main className="prefs-body">
            <SearchResults query={query.trim()} ctx={ctx} />
          </main>
        ) : (
          <>
            <nav className="tabs" role="tablist" aria-label={t.window}>
              {TABS.map((x) => (
                <button key={x} type="button" role="tab" id={`mtab-${x}`} aria-selected={tab === x} aria-controls={`mpanel-${x}`} onClick={() => setTab(x)}>
                  {t.tabs[x]}
                </button>
              ))}
            </nav>
            <main className="prefs-body" role="tabpanel" id={`mpanel-${tab}`} aria-labelledby={`mtab-${tab}`}>
              {tab === 'journal' && <Journal ctx={ctx} />}
              {tab === 'facts' && <Facts ctx={ctx} />}
              {tab === 'entities' && <Entities ctx={ctx} />}
              {tab === 'activity' && <Activity ctx={ctx} />}
              {tab === 'summaries' && <Summaries ctx={ctx} />}
            </main>
          </>
        )}
      </div>
      {confirm && <ConfirmDialog confirm={confirm} onClose={closeConfirm} />}
    </>
  );
}
