import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { DiscoveredTool, ModuleView, Risk } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { displayText } from '../graph/text';
import { Badge } from '../ui/Badge';
import { Button } from '../ui/Button';
import { ConfirmDialog } from '../ui/ConfirmDialog';
import { RowSwitch, SettingRow } from '../ui/Group';
import { PlainText } from '../ui/PlainText';
import { ToolReview } from './ModuleInstall';
import { OAuthSignIn } from './OAuthSignIn';
import { approvalOf, canInstall, moduleError, reviewRows, riskOptions, type ModulesEvent, type ModulesState, type ReviewRow } from './modulesStore';

const t = fr.modules;
const NAME_MAX = 60;

/**
 * One installed module, a row of « Modules ajoutés »: its switch, status and permissions (« tout Internet » in red),
 * the approval of changed tools, sign-in, tools and their risk, journal and removal (after a confirmation).
 * Everything the module or its server says is plain text.
 */
export function ModuleDetails({
  anchor,
  view,
  state,
  dispatch,
  reload,
}: {
  anchor: string;
  view: ModuleView;
  state: ModulesState;
  dispatch: (ev: ModulesEvent) => void;
  reload: () => void;
}) {
  const [error, setError] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);
  // The pin review: exactly what the owner approves (bound to its digest).
  const [pins, setPins] = useState<{ digest: string; rows: ReviewRow[] } | null>(null);
  const reviewPins = () =>
    void invoke<{ tools: DiscoveredTool[]; digest: string }>('modules_review_pins', { params: { id: view.id } })
      .then((r) => setPins({ digest: r.digest, rows: reviewRows({ tools: r.tools, manifest: null, warnings: [] }) }))
      .catch((e: unknown) => setError(moduleError(e)));
  const approvePins = () => {
    if (!pins) return;
    const approval = approvalOf(pins.rows, view.permissions, 'online');
    void invoke('modules_update', { params: { id: view.id, approvedPins: { digest: pins.digest, tools: approval.tools } } })
      .then(() => {
        setPins(null);
        setError(null);
        reload();
      })
      .catch((e: unknown) => {
        setPins(null);
        setError(moduleError(e));
      });
  };
  const setPinRow = (i: number, patch: Partial<ReviewRow>) => setPins((p) => (p ? { ...p, rows: p.rows.map((r, j) => (j === i ? { ...r, ...patch } : r)) } : p));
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
    invoke('modules_remove', { id: view.id })
      .then(() => dispatch({ kind: 'removed', id: view.id }))
      .catch((e: unknown) => setError(moduleError(e)))
      .finally(() => setConfirming(false));
  const p = view.permissions;
  const log = state.logs[view.id];
  const name = displayText(view.name, NAME_MAX);
  return (
    <SettingRow
      id={anchor}
      label={name}
      hint={`${t.kind[view.kind as keyof typeof t.kind] ?? displayText(view.kind, 24)} · ${t.status[view.status]}`}
      control={<RowSwitch rowId={anchor} checked={view.enabled} onChange={(enabled) => update({ enabled })} />}
    >
      <dl className="module-permissions" aria-label={t.permissions}>
        <div>
          <dt>{t.network.label}</dt>
          <dd className={p.network === 'any' ? 'net-any' : undefined}>
            {p.network === 'none' ? t.network.none : p.network === 'any' ? t.network.any : <PlainText value={p.network.hosts.join(', ')} max={Infinity} />}
          </dd>
        </div>
        {p.read.length > 0 && (
          <div>
            <dt>{t.readShort}</dt>
            <dd>
              <PlainText value={p.read.join(', ')} max={Infinity} />
            </dd>
          </div>
        )}
        {p.write.length > 0 && (
          <div>
            <dt>{t.writeShort}</dt>
            <dd>
              <PlainText value={p.write.join(', ')} max={Infinity} />
            </dd>
          </div>
        )}
      </dl>
      {view.status === 'needs_approval' && !pins && (
        <div className="actions actions-start">
          <Button variant="primary" onClick={reviewPins}>
            {t.approve}
          </Button>
        </div>
      )}
      {pins && (
        <div className="module-pins" role="group" aria-label={t.pins.title}>
          <strong>{t.pins.title}</strong>
          {pins.rows.length === 0 && <p className="ui-hint">{t.pins.empty}</p>}
          <ToolReview rows={pins.rows} setRow={setPinRow} />
          <div className="actions actions-start">
            <Button variant="primary" disabled={!canInstall({ tools: [], manifest: null, warnings: [] }, pins.rows)} onClick={approvePins}>
              {t.pins.approve}
            </Button>
            <Button variant="plain" onClick={() => setPins(null)}>
              {fr.prefs.cancel}
            </Button>
          </div>
        </div>
      )}
      {view.draft && <OAuthSignIn draft={view.draft} state={state.oauth[view.id]} dispatch={dispatch} />}
      {view.tools.length > 0 && (
        <ul className="list module-tools" aria-label={t.tools}>
          {view.tools.map((tool) => (
            <li key={tool.exposedName} className="list-row">
              <span className="list-main">
                <span>
                  <PlainText value={tool.name} max={NAME_MAX} />
                  {tool.pinned !== 'ok' && <Badge tone="warn">{t.pinned[tool.pinned]}</Badge>}
                </span>
                {tool.locked && <span className="ui-hint">{t.lockedRisk}</span>}
              </span>
              {tool.pinned !== 'new' && (
                <select
                  value={tool.risk}
                  disabled={tool.locked}
                  aria-label={`${t.review.risk} ${displayText(tool.name, NAME_MAX)}`}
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
      )}
      <div className="actions actions-start">
        <Button variant="secondary" onClick={showLog}>
          {t.log}
        </Button>
        <Button variant="destructive" onClick={() => setConfirming(true)}>
          {t.remove}
        </Button>
      </div>
      {log &&
        (log.length ? (
          <pre className="module-log">
            <PlainText value={log.join('\n')} max={Infinity} multiline />
          </pre>
        ) : (
          <p className="ui-hint">{t.logEmpty}</p>
        ))}
      {error && (
        <p className="ui-error" role="alert">
          {error}
        </p>
      )}
      {confirming && (
        <ConfirmDialog destructive title={t.removeConfirm} body={name} confirmLabel={t.removeYes} onCancel={() => setConfirming(false)} onConfirm={remove} />
      )}
    </SettingRow>
  );
}
