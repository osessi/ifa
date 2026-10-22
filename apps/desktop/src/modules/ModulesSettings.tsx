import { useCallback, useEffect, useReducer, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import type { ModuleView } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { notifySave } from '../ui/SaveToast';
import { displayText } from '../graph/text';
import { Button } from '../ui/Button';
import { RowSwitch, SettingRow, SettingsGroup } from '../ui/Group';
import { ModuleDetails } from './ModuleDetails';
import { ModuleInstall } from './ModuleInstall';
import { builtinName, initialModules, reduceModules, withBuiltin } from './modulesStore';

const t = fr.modules;
const DISABLED_KEY = 'modules.disabled';

/** « Bô »: built-in modules (one switch each), the modules you added, and « Ajouter un module ». */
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
        notifySave('saved');
        reload();
      })
      .catch(() => setFailed(true));
  };
  const builtins = state.items.filter((m) => m.builtin);
  const installed = state.items.filter((m) => !m.builtin);
  return (
    <>
      {failed && <p className="settings-status">{fr.prefs.brainUnavailable}</p>}
      <SettingsGroup id="modules.builtin" title={t.builtin.title} footer={t.intro}>
        {builtins.map((m, i) => (
          <SettingRow
            key={m.id}
            id={`modules.builtin_${i}`}
            label={displayText(builtinName(m.id), 60)}
            control={<RowSwitch rowId={`modules.builtin_${i}`} checked={!disabled.includes(m.id)} onChange={(on) => toggleBuiltin(m.id, on)} />}
          />
        ))}
      </SettingsGroup>
      <SettingsGroup id="modules.list" title={t.installed.title}>
        {installed.length === 0 && <SettingRow id="modules.empty" label={t.installed.empty} control={null} />}
        {installed.map((m, i) => (
          <ModuleDetails key={m.id} anchor={`modules.module_${i}`} view={m} state={state} dispatch={dispatch} reload={reload} />
        ))}
        {!adding && (
          <SettingRow
            id="modules.add"
            label={t.add}
            control={
              <Button variant="secondary" onClick={() => setAdding(true)}>
                {fr.prefs.add}
              </Button>
            }
          />
        )}
      </SettingsGroup>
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
    </>
  );
}
