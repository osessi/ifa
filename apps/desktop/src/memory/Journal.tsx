import { useCallback, useEffect, useRef, useState } from 'react';
import type { AuditRow } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { Badge } from '../ui/Badge';
import { Button } from '../ui/Button';
import { PlainText } from '../ui/PlainText';
import { Segmented } from '../ui/Segmented';
import { JOURNAL_FILTERS, journalBadge, journalLabel, journalMatches, journalTone, journalTrigger, type JournalFilter } from './journalLogic';
import { groupByDay } from './memoryLogic';

const t = fr.memory.legba;
const TZ = Intl.DateTimeFormat().resolvedOptions().timeZone;
const time = (ms: number) => new Intl.DateTimeFormat('fr-FR', { hour: '2-digit', minute: '2-digit' }).format(ms);

interface Props {
  /** A memory command through the core's unlock gate (MemoryView's `call`). */
  call: <T>(cmd: string, args: Record<string, unknown>) => Promise<T>;
  fail: (e: unknown) => void;
  version: number;
}

function Row({ row }: { row: AuditRow }) {
  const badge = journalBadge(row);
  const tone = journalTone(row);
  return (
    <li className="mem-row">
      <div className="mem-row-head">
        <span className="mem-time">{time(row.ts)}</span>
        {/* An unknown action shows as its code: plain text, like the tool and trigger codes. */}
        <PlainText value={journalLabel(row)} />
        {row.tool && (
          <span className="hint">
            · <PlainText value={row.tool} max={64} />
          </span>
        )}
        {row.trigger && (
          <span className="hint">
            · <PlainText value={journalTrigger(row.trigger)} max={64} />
          </span>
        )}
        <span className="grow" />
        {badge && tone && <Badge tone={tone}>{badge}</Badge>}
      </div>
    </li>
  );
}

/** « Journal de Legba »: what Legba allowed, asked or blocked (spec §9). Read-only, codes only. */
export function LegbaJournal({ call, fail, version }: Props) {
  const [rows, setRows] = useState<AuditRow[] | null>(null);
  const [next, setNext] = useState<number | null>(null);
  const [filter, setFilter] = useState<JournalFilter>('all');
  const [check, setCheck] = useState<{ text: string; tone: 'ok' | 'danger' } | 'busy' | null>(null);
  const [failed, setFailed] = useState(false);
  // One page at a time; a reload makes any page still on its way stale.
  const [paging, setPaging] = useState(false);
  const pagingNow = useRef(false);
  const generation = useRef(0);

  const load = useCallback(
    async (before?: number) => {
      if (before && pagingNow.current) return;
      const mine = before ? generation.current : ++generation.current;
      if (before) {
        pagingNow.current = true;
        setPaging(true);
      }
      try {
        const r = await call<{ rows: AuditRow[]; next: number | null }>('memory_audit_list', {
          params: before ? { before } : {},
        });
        if (mine !== generation.current) return;
        setRows((cur) => (before ? [...(cur ?? []), ...r.rows] : r.rows));
        setNext(r.next);
        setFailed(false);
      } catch (e) {
        if (mine === generation.current && !before) setFailed(true);
        fail(e);
      } finally {
        if (before) {
          pagingNow.current = false;
          setPaging(false);
        }
      }
    },
    [call, fail],
  );
  useEffect(() => void load(), [load, version]);

  const verify = async () => {
    setCheck('busy');
    try {
      const r = await call<{ ok: boolean; brokenAt: number | null }>('memory_audit_verify', { params: {} });
      setCheck(r.ok ? { text: t.intact, tone: 'ok' } : { text: fmt(t.broken, { id: r.brokenAt ?? '?' }), tone: 'danger' });
    } catch (e) {
      setCheck(null);
      fail(e);
    }
  };

  if (!rows)
    return failed ? (
      <p className="hint" role="alert">
        {fr.memory.loadFailed}{' '}
        <Button variant="plain" size="small" onClick={() => void load()}>
          {fr.setup.retry}
        </Button>
      </p>
    ) : null;
  const shown = rows.filter((r) => journalMatches(r, filter));
  return (
    <>
      <p className="hint">{t.intro}</p>
      <div className="actions actions-start">
        <Segmented
          label={fr.memory.tabs.legba}
          options={JOURNAL_FILTERS.map((f) => ({ value: f, label: t.filters[f] }))}
          value={filter}
          onChange={setFilter}
        />
        <span className="grow" />
        <Button variant="secondary" disabled={check === 'busy'} onClick={() => void verify()}>
          {check === 'busy' ? t.verifying : t.verify}
        </Button>
      </div>
      <p role="status">{check && check !== 'busy' && <Badge tone={check.tone}>{check.text}</Badge>}</p>
      {rows.length === 0 && <p className="hint">{t.empty}</p>}
      {rows.length > 0 && shown.length === 0 && <p className="hint">{t.emptyFilter}</p>}
      {groupByDay(shown, TZ).map((g) => (
        <section key={g.day} className="group">
          <h3>{g.label}</h3>
          <ul className="list">
            {g.items.map((r) => (
              <Row key={r.id} row={r} />
            ))}
          </ul>
        </section>
      ))}
      {next !== null && (
        <div className="actions actions-start">
          <Button variant="secondary" disabled={paging} onClick={() => void load(next)}>
            {fr.memory.more}
          </Button>
        </div>
      )}
    </>
  );
}
