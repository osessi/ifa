import { useEffect } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { ModuleDraft } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { Badge } from '../ui/Badge';
import { Button } from '../ui/Button';
import { PlainText } from '../ui/PlainText';
import { scopesToAsk, type ModulesEvent, type OAuthState } from './modulesStore';

const t = fr.modules.oauth;

/**
 * « Se connecter » of a remote module: the scopes Ifa asks are listed before the browser opens; the core opens the
 * authorization server's page and keeps the tokens (`oauth-done` follows). The module must be registered first.
 * Scopes and the host come from the server or the owner's form: plain text.
 */
export function OAuthSignIn({ draft, state, dispatch }: { draft: ModuleDraft; state: OAuthState | undefined; dispatch: (ev: ModulesEvent) => void }) {
  const scopes = scopesToAsk(draft);
  const slug = draft.slug;
  useEffect(() => {
    void invoke<{ signedIn: boolean; scopes: string[] }>('oauth_status', { slug })
      .then((s) => dispatch({ kind: 'oauth_status', slug, signedIn: s.signedIn, scopes: s.scopes }))
      .catch(() => undefined);
  }, [slug, dispatch]);
  if (scopes === null || draft.kind !== 'mcp_http' || draft.auth.kind !== 'oauth') return null;
  const auth = draft.auth;
  const begin = () =>
    void invoke<{ authorizeHost: string; scopes: string[] }>('oauth_begin', { slug, url: draft.url, clientId: auth.clientId, scopes })
      .then((r) => dispatch({ kind: 'oauth_opened', slug, host: r.authorizeHost, scopes: r.scopes }))
      .catch(() => dispatch({ kind: 'oauth_done', slug, ok: false }));
  const line = (text: string) => <PlainText value={text} max={Infinity} />;
  return (
    <div className="module-oauth">
      <p className="ui-hint">{line(scopes.length ? fmt(t.scopesBefore, { scopes: scopes.join(', ') }) : t.noScopes)}</p>
      <div className="row-controls">
        <Badge tone={state?.signedIn ? 'ok' : 'warn'}>{state?.signedIn ? t.connected : t.reconnect}</Badge>
        <Button variant="secondary" onClick={begin}>
          {t.signIn}
        </Button>
      </div>
      {state?.openedAt && (
        <p className="ui-hint" aria-live="polite">
          {line(state.asked.length ? fmt(t.asked, { host: state.openedAt, scopes: state.asked.join(', ') }) : fmt(t.askedDefault, { host: state.openedAt }))}
        </p>
      )}
      {state?.signedIn && state.scopes.length > 0 && <p className="ui-hint">{line(fmt(t.granted, { scopes: state.scopes.join(', ') }))}</p>}
      {state?.failed && <p className="ui-error">{t.failed}</p>}
    </div>
  );
}
