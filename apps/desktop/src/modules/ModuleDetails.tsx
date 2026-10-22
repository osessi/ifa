import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { ModuleView, Risk } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { OAuthSignIn } from './OAuthSignIn';
import { moduleError, riskOptions, type ModulesEvent, type ModulesState } from './modulesStore';

const t = fr.modules;

const networkText = (n: ModuleView['permissions']['network']) => (n === 'none' ? t.network.none : n === 'any' ? t.network.any : n.hosts.join(', '));

/** One installed module: status, permissions, tools and their risk, approval of changes, journal, removal. */
export function ModuleDetails({
  view,
  state,
  dispatch,
  reload,
}: {
  view: ModuleView;
  state: ModulesState;
  dispatch: (ev: ModulesEvent) => void;
  reload: () => void;
}) {
  const [error, setError] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);
  const update = (params: Record<string, unknown>) =>
    void invoke('modules_update', { params: { id: view.id, ...params } })
      .then(() => {
        setError(null);
        reload();
      })
      .catch((e: unknown) => setError(moduleError(e)));
  const showLog = () =>
    void invoke<{ lines: string[] }>('modules_log', { params: { id: view.id } })
      .then((r) => dispatch({ kind: 'log', id: view.id, lines: r.lines }))
      .catch((e: unknown) => setError(moduleError(e)));
  const remove = () =>
    void invoke('modules_remove', { id: view.id })
      .then(() => dispatch({ kind: 'removed', id: view.id }))
      .catch((e: unknown) => setError(moduleError(e)));
  const p = view.permissions;
  const log = state.logs[view.id];
  return (
    <li className="module">
      <div className="list-row">
        <span className="list-main">
          <strong>{view.name}</strong>
          <span className="hint">
            {t.kind[view.kind as keyof typeof t.kind] ?? view.kind} · {t.status[view.status]}
          </span>
        </span>
        <label className="check">
          <input type="checkbox" checked={view.enabled} onChange={(e) => update({ enabled: e.target.checked })} />
          <span>{t.enabled}</span>
        </label>
      </div>
      <p className="hint">
        {t.permissions} — {t.network.label} : <span className={p.network === 'any' ? 'net-any' : undefined}>{networkText(p.network)}</span>
        {p.read.length > 0 && ` · ${t.read.replace(' (un par ligne)', '')} : ${p.read.join(', ')}`}
        {p.write.length > 0 && ` · ${t.write.replace(' (un par ligne)', '')} : ${p.write.join(', ')}`}
      </p>
      {view.status === 'needs_approval' && (
        <button type="button" className="btn btn-primary" onClick={() => update({ approvePins: true })}>
          {t.approve}
        </button>
      )}
      {view.draft && <OAuthSignIn draft={view.draft} state={state.oauth[view.id]} dispatch={dispatch} />}
      <ul className="list" aria-label={t.tools}>
        {view.tools.map((tool) => (
          <li key={tool.exposedName} className="list-row">
            <span className="list-main">
              <span>
                {tool.name}
                {tool.pinned !== 'ok' && <span className="tag tag-warn">{t.pinned[tool.pinned]}</span>}
              </span>
              {tool.locked && <span className="hint">{t.lockedRisk}</span>}
            </span>
            {tool.pinned !== 'new' && (
              <select
                value={tool.risk}
                disabled={tool.locked}
                aria-label={`${t.review.risk} ${tool.name}`}
                onChange={(e) => update({ toolRisks: { [tool.exposedName]: e.target.value as Risk } })}
              >
                {riskOptions(tool.locked).map((r) => (
                  <option key={r} value={r}>
                    {t.risk[r]}
                  </option>
                ))}
              </select>
            )}
          </li>
        ))}
      </ul>
      <div className="actions actions-start">
        <button type="button" className="btn" onClick={showLog}>
          {t.log}
        </button>
        {confirming ? (
          <>
            <span>{t.removeConfirm}</span>
            <button type="button" className="btn btn-danger" onClick={remove}>
              {t.removeYes}
            </button>
            <button type="button" className="btn" onClick={() => setConfirming(false)}>
              {fr.prefs.cancel}
            </button>
          </>
        ) : (
          <button type="button" className="btn btn-danger" onClick={() => setConfirming(true)}>
            {t.remove}
          </button>
        )}
      </div>
      {log && (log.length ? <pre className="module-log">{log.join('\n')}</pre> : <p className="hint">{t.logEmpty}</p>)}
      {error && <p className="note note-error">{error}</p>}
    </li>
  );
}
