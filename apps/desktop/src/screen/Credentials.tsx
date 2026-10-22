import { useEffect, useState, type FormEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../i18n/fr.json';
import { Button } from '../ui/Button';
import { ConfirmDialog } from '../ui/ConfirmDialog';
import { SettingsGroup } from '../ui/Group';
import { PlainText } from '../ui/PlainText';
import { fmt } from '../i18n/format';
import { displayText } from '../graph/text';

interface Credential {
  host: string;
  account: string;
}

/** Site credentials kept by the core in Ifa's keychain store; the list never holds passwords. */
export function Credentials() {
  const [list, setList] = useState<Credential[] | null | undefined>(undefined);
  const [host, setHost] = useState('');
  const [account, setAccount] = useState('');
  const [password, setPassword] = useState('');
  const [failed, setFailed] = useState(false);
  const reload = () =>
    invoke<Credential[] | null>('credentials_list')
      .then(setList)
      .catch(() => setList(null));
  useEffect(() => void reload(), []);

  const add = async (e: FormEvent) => {
    e.preventDefault();
    if (!host.trim() || !account.trim() || !password) return;
    const value = password;
    // The field empties at once: the password stays in the page only for the call.
    setPassword('');
    try {
      await invoke('credential_set', { host: host.trim(), account: account.trim(), password: value });
      setHost('');
      setAccount('');
      setFailed(false);
    } catch {
      setFailed(true);
    }
    void reload();
  };
  const [removing, setRemoving] = useState<Credential | null>(null);
  const remove = (c: Credential) =>
    invoke('credential_delete', { host: c.host, account: c.account })
      .catch(() => setFailed(true))
      .then(reload)
      .finally(() => setRemoving(null));

  return (
    <SettingsGroup id="screen.credentials" title={fr.prefs.screen.credentials.title}>
      <p className="hint">{fr.prefs.screen.credentials.hint}</p>
      {list === null && <p className="note note-warn">{fr.prefs.screen.credentials.unavailable}</p>}
      {list && list.length === 0 && <p className="hint">{fr.prefs.screen.credentials.none}</p>}
      {list && list.length > 0 && (
        <ul className="list">
          {list.map((c) => (
            <li key={`${c.host}\n${c.account}`} className="list-row">
              <span className="list-main">
                <PlainText value={fmt(fr.prefs.screen.credentials.entry, { account: c.account, host: c.host })} />
              </span>
              <Button variant="destructive" onClick={() => setRemoving(c)}>
                {fr.prefs.remove}
              </Button>
            </li>
          ))}
        </ul>
      )}
      <form className="inline-form" onSubmit={(e) => void add(e)}>
        <label className="field grow">
          {fr.prefs.screen.credentials.host}
          <input type="text" value={host} spellCheck={false} autoComplete="off" onChange={(e) => setHost(e.target.value)} />
        </label>
        <label className="field grow">
          {fr.prefs.screen.credentials.account}
          <input type="text" value={account} spellCheck={false} autoComplete="off" onChange={(e) => setAccount(e.target.value)} />
        </label>
        <label className="field grow">
          {fr.prefs.screen.credentials.password}
          <input type="password" value={password} autoComplete="off" onChange={(e) => setPassword(e.target.value)} />
        </label>
        <button type="submit" className="btn btn-primary">
          {fr.prefs.add}
        </button>
      </form>
      {failed && <p className="note note-error">{fr.prefs.saveFailed}</p>}
      {removing && (
        <ConfirmDialog
          destructive
          title={fr.prefs.screen.credentials.removeTitle}
          body={fmt(fr.prefs.screen.credentials.removeBody, { account: displayText(removing.account, 200), host: displayText(removing.host, 253) })}
          confirmLabel={fr.prefs.remove}
          onCancel={() => setRemoving(null)}
          onConfirm={() => remove(removing)}
        />
      )}
    </SettingsGroup>
  );
}
