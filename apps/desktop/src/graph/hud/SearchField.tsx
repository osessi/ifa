import type { MemoryHit } from '@ifa/protocol';
import { useEffect, useState, type CSSProperties, type RefObject } from 'react';
import fr from '../../i18n/fr.json';
import { TEXT_MAX, displayText } from '../text';
import type { Call } from './Inspector';

const t = fr.graph;
const DEBOUNCE_MS = 250;
const LIMIT = 20;

// Words of French and English time phrases (the brain reads the phrase itself; this only spots a query made of them).
const TIME_WORDS = new Set(
  (
    'il y a ago de du des le la l les en in on ce cet cette this last dernier derniere derniers dernieres passe passee ' +
    'jour jours day days semaine semaines week weeks mois month months an ans annee annees year years ' +
    'hier avant-hier avant aujourd hui aujourdhui today yesterday matin soir apres-midi apres midi nuit morning afternoon evening night ' +
    'depuis since un une deux trois quatre cinq six sept huit neuf dix one two three four five six seven eight nine ten ' +
    'lundi mardi mercredi jeudi vendredi samedi dimanche monday tuesday wednesday thursday friday saturday sunday ' +
    'janvier fevrier mars avril mai juin juillet aout septembre octobre novembre decembre ' +
    'january february march april may june july august september october november december 1er'
  ).split(' '),
);
const FILLER = new Set('il y a de du des le la l les en in on ce cet cette this the'.split(' '));
const NUMBER = /^(\d{1,4}|\d{4}-\d{2}-\d{2}|\d{1,2}\/\d{1,2}\/\d{4})$/;

/** A query made only of a time phrase (« il y a deux jours », « la semaine dernière », « mardi »). */
export function isTimePhrase(q: string): boolean {
  const words = q
    .normalize('NFKD')
    .replace(/\p{M}/gu, '')
    .toLowerCase()
    .replace(/[’‘']/g, ' ')
    .split(/[\s,.]+/)
    .filter(Boolean);
  return words.length > 0 && words.every((w) => TIME_WORDS.has(w) || NUMBER.test(w)) && words.some((w) => !FILLER.has(w));
}

/** The graph node a hit opens (a fact opens its first source moment). */
function nodeOf(h: MemoryHit): string | null {
  if (h.kind === 'fact') return h.episodeIds[0] ? `episode:${h.episodeIds[0]}` : null;
  return `${h.kind}:${h.id}`;
}

/**
 * ⌘F: the memory's own search, results as plain text; Enter or a click flies to the item. A query that is only a
 * time phrase jumps to that period instead. Search never modifies anything.
 */
export function SearchField(p: {
  call: Call;
  inputRef: RefObject<HTMLInputElement | null>;
  onPick: (id: string) => void;
  onJump: (range: { from: number; to: number }) => void;
  onFail: (e: unknown) => void;
  style?: CSSProperties;
}) {
  const [query, setQuery] = useState('');
  const [hits, setHits] = useState<{ id: string; text: string }[] | null>(null);
  const [active, setActive] = useState(0);
  const { call, onJump, onFail } = p;

  useEffect(() => {
    const q = query.trim();
    setHits(null);
    setActive(0);
    if (!q) return;
    let live = true;
    const timer = setTimeout(() => {
      const run = async () => {
        if (isTimePhrase(q)) {
          const r = await call<{ range: { from: number; to: number } | null }>('memory_search', { query: '', when: q, limit: 1 });
          if (!live) return;
          if (r.range) return onJump(r.range);
        }
        const r = await call<{ hits: MemoryHit[] }>('memory_search', { query: q, limit: LIMIT });
        if (!live) return;
        const seen = new Set<string>();
        const list: { id: string; text: string }[] = [];
        for (const h of r.hits) {
          const id = nodeOf(h);
          if (!id || seen.has(id)) continue;
          seen.add(id);
          list.push({ id, text: displayText(h.text, TEXT_MAX.title) });
        }
        setHits(list);
      };
      run().catch((e) => live && onFail(e));
    }, DEBOUNCE_MS);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [query, call, onJump, onFail]);

  const pick = (id: string) => {
    p.onPick(id);
    setHits(null);
  };

  return (
    <div className="graph-search" style={p.style}>
      <input
        ref={p.inputRef}
        type="search"
        role="searchbox"
        placeholder={t.search}
        aria-label={t.searchLabel}
        value={query}
        maxLength={500}
        onChange={(e) => setQuery(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Escape') {
            setQuery('');
            e.currentTarget.blur();
          } else if (e.key === 'ArrowDown' && hits?.length) {
            e.preventDefault();
            setActive((a) => Math.min(hits.length - 1, a + 1));
          } else if (e.key === 'ArrowUp' && hits?.length) {
            e.preventDefault();
            setActive((a) => Math.max(0, a - 1));
          } else if (e.key === 'Enter' && hits?.[active]) {
            pick(hits[active].id);
          }
        }}
      />
      {hits && query.trim() && (
        <ul className="gs-results" role="listbox" aria-label={t.searchLabel}>
          {hits.length === 0 && <li className="gs-empty">{t.searchEmpty}</li>}
          {hits.map((h, i) => (
            <li key={h.id} role="option" aria-selected={i === active}>
              <button type="button" className="gs-hit plain" dir="auto" onMouseEnter={() => setActive(i)} onClick={() => pick(h.id)}>
                {h.text}
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
