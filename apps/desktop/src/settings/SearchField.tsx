import { useState, type KeyboardEvent, type ReactNode, type Ref } from 'react';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { Icon } from '../ui/Icon';
import { searchSettings, type SettingEntry } from './searchIndex';

const RESULTS_ID = 'settings-results';
const optionId = (i: number) => `settings-result-${i}`;

interface Props {
  inputRef: Ref<HTMLInputElement>;
  onChoose: (entry: SettingEntry) => void;
  /** Shown while the field is empty (the section list). */
  children: ReactNode;
}

/** Search field; while it holds a query, its results (a listbox) replace `children`. */
export function SearchField({ inputRef, onChoose, children }: Props) {
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const results = searchSettings(query);
  const searching = query.trim() !== '';
  const choose = (e: SettingEntry | undefined) => {
    if (!e) return;
    setQuery('');
    onChoose(e);
  };
  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Escape' && query) {
      e.preventDefault();
      setQuery('');
    } else if ((e.key === 'ArrowDown' || e.key === 'ArrowUp') && results.length) {
      e.preventDefault();
      const step = e.key === 'ArrowDown' ? 1 : -1;
      setActive((a) => (a + step + results.length) % results.length);
    } else if (e.key === 'Enter') {
      e.preventDefault();
      choose(results[active]);
    }
  };
  return (
    <>
      <div className="settings-search">
        <Icon name="search" size={13} />
        <input
          ref={inputRef}
          type="search"
          role="combobox"
          aria-expanded={searching}
          aria-autocomplete="list"
          value={query}
          placeholder={fr.settings.search.placeholder}
          aria-label={fr.settings.search.label}
          aria-controls={searching ? RESULTS_ID : undefined}
          aria-activedescendant={searching && results.length ? optionId(active) : undefined}
          spellCheck={false}
          autoComplete="off"
          onChange={(e) => {
            setQuery(e.target.value);
            setActive(0);
          }}
          onKeyDown={onKeyDown}
        />
      </div>
      <p className="visually-hidden" role="status">
        {!searching || results.length === 0 ? '' : results.length === 1 ? fr.settings.search.countOne : fmt(fr.settings.search.count, { n: results.length })}
      </p>
      {!searching ? (
        children
      ) : results.length === 0 ? (
        <div className="settings-search-empty" role="status">
          <p>{fr.settings.search.none}</p>
          <p className="ui-hint">{fr.settings.search.noneHint}</p>
        </div>
      ) : (
        <ul id={RESULTS_ID} role="listbox" aria-label={fr.settings.search.results} className="settings-results">
          {results.map((r, i) => (
            <li
              key={r.id}
              id={optionId(i)}
              role="option"
              aria-selected={i === active}
              className="settings-result"
              // The focus stays in the field.
              onMouseDown={(e) => e.preventDefault()}
              onMouseEnter={() => setActive(i)}
              onClick={() => choose(r)}
            >
              <span className="settings-result-label">{r.label}</span>
              <span className="settings-result-section">{fr.settings.nav.sections[r.section]}</span>
            </li>
          ))}
        </ul>
      )}
    </>
  );
}
