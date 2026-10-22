import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { Discovery, ModuleDraft, ModulePermissions, ModuleView } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { displayText } from '../graph/text';
import { Button } from '../ui/Button';
import { SettingRow, SettingsGroup } from '../ui/Group';
import { PlainText } from '../ui/PlainText';
import { Segmented } from '../ui/Segmented';
import { OAuthSignIn } from './OAuthSignIn';
import {
  approvalOf,
  canInstall,
  claimsOf,
  hasClaim,
  schemaParams,
  slugTaken,
  withClaim,
  emptyForm,
  moduleError,
  originOf,
  permissionsOf,
  reviewRows,
  riskOptions,
  rowBlocks,
  secretNamesOf,
  validSecretName,
  validateDraft,
  warningText,
  type DraftForm,
  type DraftKind,
  type ModulesEvent,
  type ModulesState,
  type ReviewRow,
  type SourcePolicy,
} from './modulesStore';

const t = fr.modules;
const KINDS: readonly DraftKind[] = ['mcp_stdio', 'mcp_http', 'ts'];
// HTTP header names: technical identifiers, shown as they are sent.
const HEADERS: readonly DraftForm['header'][] = ['Authorization', 'X-Api-Key'];

/** Text from the module, its server or its manifest: plain, isolated, never cut. */
const plain = (text: string) => <PlainText value={text} max={Infinity} />;

/**
 * Every tool of a review (install or changed pins), as the owner edits it: keep it, its description as the model
 * will read it, its parameters and its risk. A destructive tool stays at Touch ID.
 */
export function ToolReview({ rows, setRow }: { rows: readonly ReviewRow[]; setRow: (i: number, patch: Partial<ReviewRow>) => void }) {
  return (
    <ul className="list module-tools" aria-label={t.tools}>
      {rows.map((row, i) => (
        <li key={row.name} className="module-tool">
          <label className="check">
            <input type="checkbox" checked={row.keep} onChange={(e) => setRow(i, { keep: e.target.checked })} />
            <strong>{plain(row.name)}</strong>
          </label>
          <label className="field">
            {t.review.description}
            <textarea rows={2} maxLength={300} value={row.description} onChange={(e) => setRow(i, { description: e.target.value })} />
          </label>
          <p className="ui-hint">{schemaParams(row.schema) ? plain(fmt(t.review.params, { params: schemaParams(row.schema) })) : t.review.noParams}</p>
          <label className="field">
            {t.review.risk}
            <select value={row.locked ? 'irreversible' : row.risk} disabled={row.locked} onChange={(e) => setRow(i, { risk: e.target.value as ReviewRow['risk'] })}>
              {riskOptions(row.locked).map((r) => (
                <option key={r} value={r}>
                  {t.risk[r]}
                </option>
              ))}
            </select>
          </label>
          {row.locked && <p className="ui-hint">{t.lockedRisk}</p>}
          {row.warnings.map((w) => {
            const text = warningText(w);
            return text ? (
              <p key={w} className={w === 'suspicious' && rowBlocks(row) ? 'ui-error' : 'ui-hint'}>
                {text}
              </p>
            ) : null;
          })}
        </li>
      ))}
    </ul>
  );
}

/** Network, read and write folders, as the owner allows them; « tout Internet » is said in red. */
function PermissionsEditor({ value, onChange }: { value: ModulePermissions; onChange: (p: ModulePermissions) => void }) {
  const kind = value.network === 'none' || value.network === 'any' ? value.network : 'hosts';
  const hosts = typeof value.network === 'object' ? value.network.hosts.join('\n') : '';
  const split = (s: string) =>
    s
      .split('\n')
      .map((l) => l.trim())
      .filter(Boolean);
  return (
    <fieldset className="plain">
      <legend>{t.permissions}</legend>
      <div className="field">
        {t.network.label}
        <Segmented
          label={t.network.label}
          options={(['none', 'hosts', 'any'] as const).map((k) => ({ value: k, label: t.network[k] }))}
          value={kind}
          onChange={(k) => onChange({ ...value, network: k === 'hosts' ? { hosts: split(hosts) } : k })}
        />
      </div>
      {kind === 'any' && <p className="net-any">{t.warning.network_any}</p>}
      {kind === 'hosts' && (
        <label className="field">
          {t.network.hostsLabel}
          <textarea rows={3} spellCheck={false} value={hosts} onChange={(e) => onChange({ ...value, network: { hosts: split(e.target.value) } })} />
        </label>
      )}
      <label className="field">
        {t.read}
        <textarea rows={2} spellCheck={false} value={value.read.join('\n')} onChange={(e) => onChange({ ...value, read: split(e.target.value) })} />
      </label>
      <label className="field">
        {t.write}
        <textarea rows={2} spellCheck={false} value={value.write.join('\n')} onChange={(e) => onChange({ ...value, write: split(e.target.value) })} />
      </label>
    </fieldset>
  );
}

/** « Ajouter un module »: the form, the secrets (sent once, never shown again), the review, then the install. */
export function ModuleInstall({ state, dispatch, done }: { state: ModulesState; dispatch: (ev: ModulesEvent) => void; done: (installed: boolean) => void }) {
  const [form, setForm] = useState<DraftForm>(emptyForm('mcp_stdio'));
  // Typed in password fields, sent to the vault on « Examiner », then cleared.
  const [secrets, setSecrets] = useState<Record<string, string>>({});
  const [newSecret, setNewSecret] = useState('');
  const [problems, setProblems] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [review, setReview] = useState<{ draft: ModuleDraft; discovery: Discovery; rows: ReviewRow[]; permissions: ModulePermissions } | null>(null);
  const [policy, setPolicy] = useState<SourcePolicy>('online');
  const [registered, setRegistered] = useState<string | null>(null);
  const set = (patch: Partial<DraftForm>) => setForm((f) => ({ ...f, ...patch }));

  const cancel = () => {
    // A draft that was registered but not installed leaves no secret behind.
    if (registered) void invoke('module_unregister', { slug: registered }).catch(() => undefined);
    done(false);
  };

  const examine = async () => {
    const v = validateDraft(form);
    if ('problems' in v) return setProblems(v.problems.map((p) => t.invalid[p]));
    setProblems([]);
    setError(null);
    setBusy(true);
    try {
      const d = v.draft;
      // Never touch an installed module's (or a built-in's) entry: checked on a fresh list before registering.
      if (registered !== d.slug) {
        const fresh = await invoke<{ items: ModuleView[] }>('modules_list', { params: {} });
        if (slugTaken(fresh.items, d.slug)) {
          setError(t.error.slug_taken);
          return;
        }
        if (registered) await invoke('module_unregister', { slug: registered });
        setRegistered(null);
      }
      await invoke('module_register', { slug: d.slug, secretNames: secretNamesOf(d), origin: originOf(d) });
      setRegistered(d.slug);
      for (const name of secretNamesOf(d)) {
        const value = secrets[name];
        if (value) await invoke('module_secret_set', { slug: d.slug, name, value });
      }
      setSecrets({});
      const discovery = await invoke<Discovery>('modules_discover', { params: { draft: d } });
      setReview({ draft: d, discovery, rows: reviewRows(discovery), permissions: permissionsOf(d, discovery) });
    } catch (e) {
      setError(moduleError(e));
    } finally {
      setBusy(false);
    }
  };

  const install = async () => {
    if (!review) return;
    setBusy(true);
    try {
      await invoke('modules_install', { params: { draft: review.draft, approval: approvalOf(review.rows, review.permissions, policy) } });
      setRegistered(null);
      done(true);
    } catch (e) {
      setError(moduleError(e));
    } finally {
      setBusy(false);
    }
  };

  const errorLine = error && (
    <p className="ui-error" role="alert">
      {error}
    </p>
  );

  if (review) {
    const { discovery, draft } = review;
    const setRow = (i: number, patch: Partial<ReviewRow>) =>
      setReview((r) => (r ? { ...r, rows: r.rows.map((row, j) => (j === i ? { ...row, ...patch } : row)) } : r));
    return (
      <SettingsGroup id="modules.review" title={t.review.title}>
        <SettingRow
          id="modules.review_module"
          label={discovery.manifest ? displayText(fmt(t.review.manifest, { name: discovery.manifest.name, version: discovery.manifest.version }), 120) : t.kind[draft.kind]}
          control={null}
        >
          {discovery.runtime && <p className="ui-hint">{plain(fmt(t.review.runtime, { path: discovery.runtime }))}</p>}
          {discovery.warnings.map((w) => (
            <p key={w} className={w === 'network_any' ? 'net-any' : 'ui-hint'}>
              {warningText(w) ?? plain(w)}
            </p>
          ))}
          {discovery.warnings.includes('needs_sign_in') && <OAuthSignIn draft={draft} state={state.oauth[draft.slug]} dispatch={dispatch} />}
          <ToolReview rows={review.rows} setRow={setRow} />
          {claimsOf(discovery).length > 0 && (
            <fieldset className="plain">
              <legend>{t.review.claims}</legend>
              {claimsOf(discovery).map((c) => (
                <label key={`${c.kind}:${JSON.stringify(c.value)}`} className="check">
                  <input
                    type="checkbox"
                    checked={hasClaim(review.permissions, c)}
                    onChange={(e) => setReview((r) => (r ? { ...r, permissions: withClaim(r.permissions, c, e.target.checked) } : r))}
                  />
                  <span className={c.kind === 'write' || (c.kind === 'network' && c.value === 'any') ? 'net-any' : undefined}>
                    {plain(
                      c.kind === 'network'
                        ? fmt(t.review.claimNetwork, { value: c.value === 'any' ? t.network.any : typeof c.value === 'object' ? c.value.hosts.join(', ') : t.network.none })
                        : fmt(c.kind === 'read' ? t.review.claimRead : t.review.claimWrite, { value: c.value }),
                    )}
                  </span>
                </label>
              ))}
            </fieldset>
          )}
          {draft.kind === 'mcp_stdio' && <PermissionsEditor value={review.permissions} onChange={(permissions) => setReview((r) => (r ? { ...r, permissions } : r))} />}
          {review.permissions.write.length > 0 && <p className="net-any">{plain(fmt(t.review.writeWarn, { paths: review.permissions.write.join(', ') }))}</p>}
          <label className="field">
            {t.review.sourcePolicy}
            <select value={policy} onChange={(e) => setPolicy(e.target.value as SourcePolicy)}>
              {(['online', 'local', 'refuse'] as const).map((p) => (
                <option key={p} value={p}>
                  {t.sourcePolicy[p]}
                </option>
              ))}
            </select>
          </label>
          <div className="actions actions-start">
            <Button variant="primary" disabled={busy || !canInstall(discovery, review.rows)} onClick={() => void install()}>
              {t.install}
            </Button>
            <Button variant="secondary" disabled={busy} onClick={() => void examine()}>
              {t.discover}
            </Button>
            <Button variant="plain" onClick={cancel}>
              {fr.prefs.cancel}
            </Button>
          </div>
          {errorLine}
        </SettingRow>
      </SettingsGroup>
    );
  }

  const secretField = (name: string) => (
    <label key={name} className="field">
      {name}
      <input type="password" autoComplete="off" value={secrets[name] ?? ''} onChange={(e) => setSecrets((s) => ({ ...s, [name]: e.target.value }))} />
    </label>
  );
  return (
    <SettingsGroup id="modules.install" title={t.add} footer={t.intro}>
      <SettingRow
        id="modules.install_kind"
        label={t.choose}
        control={
          <Segmented
            label={t.choose}
            options={KINDS.map((k) => ({ value: k, label: t.kind[k] }))}
            value={form.kind}
            onChange={(k) => setForm({ ...emptyForm(k), name: form.name, slug: form.slug })}
          />
        }
      >
        <div className="inline-form">
          <label className="field grow">
            {t.fields.name}
            <input type="text" maxLength={60} value={form.name} onChange={(e) => set({ name: e.target.value })} />
          </label>
          <label className="field grow">
            {t.fields.slug}
            <input type="text" maxLength={16} value={form.slug} spellCheck={false} onChange={(e) => set({ slug: e.target.value.toLowerCase() })} />
          </label>
        </div>
        {form.kind === 'mcp_stdio' && (
          <>
            <label className="field">
              {t.fields.command}
              <input type="text" spellCheck={false} value={form.command} onChange={(e) => set({ command: e.target.value })} />
            </label>
            <label className="field">
              {t.fields.args}
              <textarea rows={3} spellCheck={false} value={form.args} onChange={(e) => set({ args: e.target.value })} />
            </label>
            <label className="field">
              {t.fields.env}
              <textarea rows={2} spellCheck={false} value={form.env} onChange={(e) => set({ env: e.target.value })} />
            </label>
            <fieldset className="plain">
              <legend>{t.fields.secrets}</legend>
              {form.secretNames.map(secretField)}
              <div className="inline-form">
                <input type="text" aria-label={t.fields.secretName} placeholder={t.fields.secretName} value={newSecret} onChange={(e) => setNewSecret(e.target.value.toUpperCase())} />
                <Button
                  variant="secondary"
                  disabled={!validSecretName(newSecret, form.secretNames)}
                  onClick={() => {
                    set({ secretNames: [...form.secretNames, newSecret] });
                    setNewSecret('');
                  }}
                >
                  {t.fields.addSecret}
                </Button>
              </div>
            </fieldset>
            <PermissionsEditor
              value={{ network: form.network === 'hosts' ? { hosts: form.hosts.split('\n').filter(Boolean) } : form.network, read: form.read.split('\n').filter(Boolean), write: form.write.split('\n').filter(Boolean) }}
              onChange={(p) =>
                set({
                  network: p.network === 'none' || p.network === 'any' ? p.network : 'hosts',
                  hosts: typeof p.network === 'object' ? p.network.hosts.join('\n') : '',
                  read: p.read.join('\n'),
                  write: p.write.join('\n'),
                })
              }
            />
          </>
        )}
        {form.kind === 'mcp_http' && (
          <>
            <label className="field">
              {t.fields.url}
              <input type="url" spellCheck={false} value={form.url} onChange={(e) => set({ url: e.target.value })} />
            </label>
            <label className="check">
              <input type="checkbox" checked={form.local} onChange={(e) => set({ local: e.target.checked })} />
              <span>{t.fields.local}</span>
            </label>
            <label className="field">
              {t.auth.label}
              <select value={form.authKind} onChange={(e) => set({ authKind: e.target.value as DraftForm['authKind'] })}>
                {(['none', 'header', 'oauth'] as const).map((k) => (
                  <option key={k} value={k}>
                    {t.auth[k]}
                  </option>
                ))}
              </select>
            </label>
            {form.authKind === 'header' && (
              <>
                <label className="field">
                  {t.auth.headerName}
                  <select value={form.header} onChange={(e) => set({ header: e.target.value as DraftForm['header'] })}>
                    {HEADERS.map((h) => (
                      <option key={h} value={h}>
                        {h}
                      </option>
                    ))}
                  </select>
                </label>
                <label className="check">
                  <input type="checkbox" checked={form.bearer} onChange={(e) => set({ bearer: e.target.checked })} />
                  <span>{t.auth.bearer}</span>
                </label>
                {secretField(form.headerSecret)}
              </>
            )}
            {form.authKind === 'oauth' && (
              <>
                <label className="field">
                  {t.fields.scopes}
                  <input type="text" spellCheck={false} value={form.scopes} onChange={(e) => set({ scopes: e.target.value })} />
                </label>
                <label className="field">
                  {t.fields.clientId}
                  <input type="text" spellCheck={false} value={form.clientId} onChange={(e) => set({ clientId: e.target.value })} />
                </label>
                <p className="ui-hint">{form.scopes.trim() ? plain(fmt(t.oauth.scopesBefore, { scopes: form.scopes.trim().split(/\s+/).join(', ') })) : t.oauth.noScopes}</p>
              </>
            )}
          </>
        )}
        {form.kind === 'ts' && (
          <label className="field">
            {t.fields.folder}
            <input type="text" spellCheck={false} value={form.folder} onChange={(e) => set({ folder: e.target.value })} />
          </label>
        )}
        {problems.map((p) => (
          <p key={p} className="ui-error">
            {p}
          </p>
        ))}
        <div className="actions actions-start">
          <Button variant="primary" disabled={busy} onClick={() => void examine()}>
            {t.discover}
          </Button>
          <Button variant="plain" onClick={cancel}>
            {fr.prefs.cancel}
          </Button>
        </div>
        {errorLine}
      </SettingRow>
    </SettingsGroup>
  );
}
