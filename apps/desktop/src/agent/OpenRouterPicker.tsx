import { useId, useState, type KeyboardEvent } from 'react';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { Badge } from '../ui/Badge';
import { Button } from '../ui/Button';
import { PlainText } from '../ui/PlainText';
import { formatPricePerM, openRouterOptions, type CloudRole, type OpenRouterModel } from './modelSettingsLogic';

const t = fr.prefs.openrouter;

/**
 * Searchable list of OpenRouter's models for one role (WAI combobox): typed words filter by name
 * or id, arrows move, Enter picks. The list stays in the page flow, so no card clips it.
 */
export function OpenRouterPicker({
  role,
  models,
  label,
  failed = false,
  onRetry,
  onPick,
}: {
  role: CloudRole;
  models: readonly OpenRouterModel[];
  label: string;
  /** The list could not be loaded: an error and « Réessayer » instead of « Chargement… ». */
  failed?: boolean;
  onRetry: () => void;
  onPick: (m: OpenRouterModel) => void;
}) {
  const id = useId();
  const [query, setQuery] = useState('');
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const rows = open ? openRouterOptions(models, role, query) : [];
  const pick = (m: OpenRouterModel) => {
    onPick(m);
    setOpen(false);
    setQuery('');
  };
  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (!open) return setOpen(true);
      const n = rows.length || 1;
      setActive((a) => (a + (e.key === 'ArrowDown' ? 1 : -1) + n) % n);
    } else if (e.key === 'Enter' && open && rows[active]) {
      e.preventDefault();
      pick(rows[active]);
    } else if (e.key === 'Escape' && open) {
      e.preventDefault();
      setOpen(false);
    }
  };
  if (failed && models.length === 0) {
    return (
      <p className="note note-error or-picker" role="status">
        {t.failed}{' '}
        <Button variant="plain" size="small" onClick={onRetry}>
          {t.retry}
        </Button>
      </p>
    );
  }
  return (
    <div className="or-picker">
      <input
        type="text"
        role="combobox"
        aria-label={label}
        aria-expanded={open}
        aria-controls={`${id}-list`}
        aria-autocomplete="list"
        aria-activedescendant={open && rows[active] ? `${id}-${active}` : undefined}
        placeholder={role === 'vision' ? t.searchVision : t.search}
        value={query}
        spellCheck={false}
        autoComplete="off"
        onChange={(e) => {
          setQuery(e.target.value);
          setActive(0);
          setOpen(true);
        }}
        onFocus={() => setOpen(true)}
        onBlur={() => setOpen(false)}
        onKeyDown={onKeyDown}
      />
      {open && (
        <ul id={`${id}-list`} role="listbox" aria-label={label} className="or-list">
          {rows.length === 0 && (
            <li role="presentation" className="hint">
              {models.length === 0 ? t.loading : t.noMatch}
            </li>
          )}
          {rows.map((m, i) => {
            const price = formatPricePerM(m.priceInPerM, m.priceOutPerM);
            return (
              <li
                key={m.id}
                id={`${id}-${i}`}
                role="option"
                aria-selected={i === active}
                className="or-option"
                // Before the input's blur closes the list.
                onMouseDown={(e) => {
                  e.preventDefault();
                  pick(m);
                }}
                onMouseEnter={() => setActive(i)}
              >
                <span className="or-name">
                  <PlainText value={m.label} max={100} />
                </span>
                <span className="or-meta">
                  <span className="muted or-id">
                    <PlainText value={m.id} max={200} />
                  </span>
                  <span className="muted">{price ? fmt(t.price, { price }) : t.priceUnknown}</span>
                  {m.vision && <Badge tone="accent">{t.vision}</Badge>}
                  <Badge tone="neutral">{t.tools}</Badge>
                </span>
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
