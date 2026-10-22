import { useCallback, useEffect, useReducer, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import type { ModuleView } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { ModuleDetails } from './ModuleDetails';
import { ModuleInstall } from './ModuleInstall';
import { builtinName, initialModules, reduceModules, withBuiltin } from './modulesStore';

const t = fr.modules;
const DISABLED_KEY = 'modules.disabled';

/** Onglet « Bô » : modules intégrés (un interrupteur chacun) et modules ajoutés par vous. */
export function ModulesSettings() {
  const [state, dispatch] = useReducer(reduceModules, initialModules);
  const [disabled, setDisabled] = useState<string[]>([]);
  const [adding, setAdding] = useState(false);
  const [failed, setFailed] = useState(false);
  const stateRef = useRef(state);
  stateRef.current = state;
  const reload = useCallback(
    () =>
      void invoke<{ items: ModuleView[] }>('modules_list', { params: {} })
        .then((r) => dispatch({ kind: 'listed', items: r.items }))
        .catch(() => setFailed(true)),
    [],
  );
  useEffect(() => {
    reload();
    void invoke<unknown>('settings_get', { key: DISABLED_KEY })
      .then((v) => setDisabled(Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []))
      .catch(() => undefined);
    const off = getCurrentWebviewWindow().listen<{ slug?: unknown; ok?: unknown }>('oauth-done', (e) => {
      const slug = e.payload?.slug;
      if (typeof slug !== 'string') return;
      const ok = e.payload?.ok === true;
      dispatch({ kind: 'oauth_done', slug, ok });
      // An installed module signed in again: tried again and restored (`needs_sign_in` → ok).
      const installed = ok && stateRef.current.items.some((m) => m.id === slug && !m.builtin);
      if (installed) void invoke('modules_update', { params: { id: slug, reconnected: true } }).finally(reload);
      else reload();
    });
    return () => void off.then((f) => f());
  }, [reload]);

  const toggleBuiltin = (id: string, on: boolean) => {
    const next = withBuiltin(disabled, id, on);
    void invoke('settings_set', { key: DISABLED_KEY, value: next })
      .then(() => {
        setDisabled(next);
        reload();
      })
      .catch(() => setFailed(true));
  };
  const builtins = state.items.filter((m) => m.builtin);
  const installed = state.items.filter((m) => !m.builtin);
  return (
    <>
      <p className="hint">{t.intro}</p>
      <section className="group">
        <h3>{t.builtin.title}</h3>
        {builtins.map((m) => (
          <label key={m.id} className="check">
            <input type="checkbox" checked={!disabled.includes(m.id)} onChange={(e) => toggleBuiltin(m.id, e.target.checked)} />
            <span>{builtinName(m.id)}</span>
          </label>
        ))}
      </section>
      <section className="group">
        <h3>{t.installed.title}</h3>
        <ul className="list">
          {installed.length === 0 && <li className="list-row muted">{t.installed.empty}</li>}
          {installed.map((m) => (
            <ModuleDetails key={m.id} view={m} state={state} dispatch={dispatch} reload={reload} />
          ))}
        </ul>
        {!adding && (
          <button type="button" className="btn" onClick={() => setAdding(true)}>
            {t.add}
          </button>
        )}
      </section>
      {adding && (
        <ModuleInstall
          state={state}
          dispatch={dispatch}
          done={(ok) => {
            setAdding(false);
            if (ok) reload();
          }}
        />
      )}
      {failed && <p className="note note-error">{fr.prefs.brainUnavailable}</p>}
    </>
  );
}
