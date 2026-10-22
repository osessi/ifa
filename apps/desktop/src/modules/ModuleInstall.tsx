import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { Discovery, ModuleDraft, ModulePermissions } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { OAuthSignIn } from './OAuthSignIn';
import type { ModuleView } from '@ifa/protocol';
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

/** Network, read and write folders, as the owner allows them. */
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
      <div className="segmented" role="group" aria-label={t.network.label}>
        {(['none', 'hosts', 'any'] as const).map((k) => (
          <button
            key={k}
            type="button"
            aria-pressed={kind === k}
            className={k === 'any' ? 'net-any' : undefined}
            onClick={() => onChange({ ...value, network: k === 'hosts' ? { hosts: split(hosts) } : k })}
          >
            {t.network[k]}
          </button>
        ))}
      </div>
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

  if (review) {
    const { discovery, draft } = review;
    const setRow = (i: number, patch: Partial<ReviewRow>) =>
      setReview((r) => (r ? { ...r, rows: r.rows.map((row, j) => (j === i ? { ...row, ...patch } : row)) } : r));
    return (
      <section className="group">
        <h3>{t.review.title}</h3>
        {discovery.manifest && <p className="hint">{fmt(t.review.manifest, { name: discovery.manifest.name, version: discovery.manifest.version })}</p>}
        {discovery.runtime && <p className="note note-warn">{fmt(t.review.runtime, { path: discovery.runtime })}</p>}
        {discovery.warnings.map((w) => (
          <p key={w} className={w === 'network_any' ? 'note note-error' : 'note note-warn'}>
            {warningText(w) ?? w}
          </p>
        ))}
        {discovery.warnings.includes('needs_sign_in') && <OAuthSignIn draft={draft} state={state.oauth[draft.slug]} dispatch={dispatch} />}
        <ul className="list">
          {review.rows.map((row, i) => (
            <li key={row.name} className="module-tool">
              <label className="check">
                <input type="checkbox" checked={row.keep} onChange={(e) => setRow(i, { keep: e.target.checked })} />
                <strong>{row.name}</strong>
              </label>
              <label className="field">
                {t.review.description}
                <textarea rows={2} maxLength={300} value={row.description} onChange={(e) => setRow(i, { description: e.target.value })} />
              </label>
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
              {row.locked && <p className="hint">{t.lockedRisk}</p>}
              <p className="hint">{schemaParams(row.schema) ? fmt(t.review.params, { params: schemaParams(row.schema) }) : t.review.noParams}</p>
              {row.warnings.map((w) => {
                const text = warningText(w);
                return text ? (
                  <p key={w} className={w === 'suspicious' && rowBlocks(row) ? 'note note-error' : 'hint'}>
                    {text}
                  </p>
                ) : null;
              })}
            </li>
          ))}
        </ul>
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
                  {c.kind === 'network'
                    ? fmt(t.review.claimNetwork, { value: c.value === 'any' ? t.network.any : typeof c.value === 'object' ? c.value.hosts.join(', ') : t.network.none })
                    : fmt(c.kind === 'read' ? t.review.claimRead : t.review.claimWrite, { value: c.value })}
                </span>
              </label>
            ))}
          </fieldset>
        )}
        {draft.kind === 'mcp_stdio' && <PermissionsEditor value={review.permissions} onChange={(permissions) => setReview((r) => (r ? { ...r, permissions } : r))} />}
        {review.permissions.write.length > 0 && <p className="note note-error">{fmt(t.review.writeWarn, { paths: review.permissions.write.join(', ') })}</p>}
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
          <button type="button" className="btn btn-primary" disabled={busy || !canInstall(discovery, review.rows)} onClick={() => void install()}>
            {t.install}
          </button>
          <button type="button" className="btn" disabled={busy} onClick={() => void examine()}>
            {t.discover}
          </button>
          <button type="button" className="btn" onClick={cancel}>
            {fr.prefs.cancel}
          </button>
        </div>
        {error && <p className="note note-error">{error}</p>}
      </section>
    );
  }

  const secretField = (name: string) => (
    <label key={name} className="field">
      {name}
      <input
        type="password"
        autoComplete="off"
        value={secrets[name] ?? ''}
        onChange={(e) => setSecrets((s) => ({ ...s, [name]: e.target.value }))}
      />
    </label>
  );
  return (
    <section className="group">
      <h3>{t.add}</h3>
      <p className="hint">{t.intro}</p>
      <div className="segmented" role="group" aria-label={t.choose}>
        {KINDS.map((k) => (
          <button key={k} type="button" aria-pressed={form.kind === k} onClick={() => setForm({ ...emptyForm(k), name: form.name, slug: form.slug })}>
            {t.kind[k]}
          </button>
        ))}
      </div>
      <label className="field">
        {t.fields.name}
        <input type="text" maxLength={60} value={form.name} onChange={(e) => set({ name: e.target.value })} />
      </label>
      <label className="field">
        {t.fields.slug}
        <input type="text" maxLength={16} value={form.slug} spellCheck={false} onChange={(e) => set({ slug: e.target.value.toLowerCase() })} />
      </label>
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
              <button
                type="button"
                className="btn"
                disabled={!validSecretName(newSecret, form.secretNames)}
                onClick={() => {
                  set({ secretNames: [...form.secretNames, newSecret] });
                  setNewSecret('');
                }}
              >
                {t.fields.addSecret}
              </button>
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
                  <option value="Authorization">Authorization</option>
                  <option value="X-Api-Key">X-Api-Key</option>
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
              <p className="hint">
                {form.scopes.trim() ? fmt(t.oauth.scopesBefore, { scopes: form.scopes.trim().split(/\s+/).join(', ') }) : t.oauth.noScopes}
              </p>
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
        <p key={p} className="note note-error">
          {p}
        </p>
      ))}
      <div className="actions actions-start">
        <button type="button" className="btn btn-primary" disabled={busy} onClick={() => void examine()}>
          {t.discover}
        </button>
        <button type="button" className="btn" onClick={cancel}>
          {fr.prefs.cancel}
        </button>
      </div>
      {error && <p className="note note-error">{error}</p>}
    </section>
  );
}
