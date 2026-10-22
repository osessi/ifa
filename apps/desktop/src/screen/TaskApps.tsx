import { useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { displayText } from '../graph/text';
import { Button } from '../ui/Button';
import { ConfirmDialog } from '../ui/ConfirmDialog';
import { RowSwitch, SettingRow, SettingsGroup } from '../ui/Group';
import {
  BANNER_APPS,
  createSaver,
  listSendGrants,
  RECAP_SCREENS,
  revokeSendGrant,
  TASK_KEYS,
  taskSettingsFromRaw,
  WHATSAPP_CLIENTS,
  withBanner,
  type RecapScreen,
  type SendGrantItem,
  type TaskSettings,
  type WhatsappClient,
} from './taskAppsStore';

type Update = (s: TaskSettings) => TaskSettings;
const FIELDS = Object.keys(TASK_KEYS) as (keyof typeof TASK_KEYS)[];

const readAll = async (): Promise<TaskSettings> => {
  const values = await Promise.all(FIELDS.map((f) => invoke<unknown>('settings_get', { key: TASK_KEYS[f] })));
  return taskSettingsFromRaw(Object.fromEntries(FIELDS.map((f, i) => [TASK_KEYS[f], values[i]])));
};

/** « Applications » groups of « Contrôle de l’écran »: how Ifa uses Gmail and WhatsApp, and the standing send grants. */
export function TaskApps() {
  const [settings, setSettings] = useState<TaskSettings | null | undefined>(undefined);
  const [failed, setFailed] = useState(false);
  // Latest wanted state, so a change made before the previous one re-rendered builds on it.
  const latest = useRef<TaskSettings | null>(null);
  const save = useMemo(() => createSaver((cmd, args) => invoke(cmd, args)), []);
  const show = (s: TaskSettings | null) => {
    latest.current = s;
    setSettings(s);
  };
  const reload = () =>
    readAll()
      .then(show)
      .catch(() => show(null));
  useEffect(() => void reload(), []);
  const onChange = (update: Update) => {
    const prev = latest.current;
    if (!prev) return;
    const next = update(prev);
    show(next);
    for (const f of FIELDS) {
      if (next[f] === prev[f]) continue;
      void save(TASK_KEYS[f], next[f])
        .then(() => setFailed(false))
        .catch(() => {
          setFailed(true);
          void reload(); // show what is really stored
        });
    }
  };
  if (settings === undefined) return null;
  if (settings === null) {
    return (
      <SettingsGroup id="screen.task_apps" title={fr.prefs.tasks.title}>
        <SettingRow id="screen.task_apps_unavailable" label={fr.prefs.tasks.unavailable} control={null} />
      </SettingsGroup>
    );
  }
  return <TaskAppsView settings={settings} failed={failed} onChange={onChange} />;
}

export function TaskAppsView({ settings, failed, onChange }: { settings: TaskSettings; failed: boolean; onChange: (u: Update) => void }) {
  const t = fr.prefs.tasks;
  return (
    <>
      <SettingsGroup id="screen.task_apps" title={t.title} footer={t.privacy}>
        <SettingRow
          id="screen.task_whatsapp"
          label={t.whatsapp.title}
          hint={t.hint}
          control={
            <select
              aria-labelledby="screen.task_whatsapp-label"
              value={settings.whatsappClient}
              onChange={(e) => {
                const v = e.target.value as WhatsappClient;
                onChange((s) => ({ ...s, whatsappClient: v }));
              }}
            >
              {WHATSAPP_CLIENTS.map((c) => (
                <option key={c} value={c}>
                  {t.whatsapp[c]}
                </option>
              ))}
            </select>
          }
        />
        <SettingRow
          id="screen.task_recap"
          label={t.recap.title}
          control={
            <select
              aria-labelledby="screen.task_recap-label"
              value={settings.recapScreen}
              onChange={(e) => {
                const v = e.target.value as RecapScreen;
                onChange((s) => ({ ...s, recapScreen: v }));
              }}
            >
              {RECAP_SCREENS.map((r) => (
                <option key={r} value={r}>
                  {t.recap[r]}
                </option>
              ))}
            </select>
          }
        />
        <SettingRow
          id="screen.task_voice"
          label={t.voice.title}
          hint={t.voice.hint}
          control={<RowSwitch rowId="screen.task_voice" checked={settings.voiceConfirm} onChange={(on) => onChange((s) => ({ ...s, voiceConfirm: on }))} />}
        />
        {failed && (
          <div>
            <p className="ui-error" role="alert">
              {fr.prefs.saveFailed}
            </p>
          </div>
        )}
      </SettingsGroup>
      <SettingsGroup id="screen.task_banners" title={t.banners.title} footer={t.banners.note}>
        {BANNER_APPS.map((app) => (
          <SettingRow
            key={app}
            id={`screen.task_banner_${app}`}
            label={t.banners[app]}
            control={<RowSwitch rowId={`screen.task_banner_${app}`} checked={settings.banners[app]} onChange={(on) => onChange((s) => ({ ...s, banners: withBanner(s.banners, app, on) }))} />}
          />
        ))}
      </SettingsGroup>
      <SendGrants />
    </>
  );
}

const grantInvoke = <T,>(cmd: 'send_grants_list' | 'send_grant_revoke', args?: Record<string, unknown>) => invoke<T>(cmd, args);

/** « Envois automatiques »: the standing send grants the core holds, each with « Retirer ». */
function SendGrants() {
  const [items, setItems] = useState<SendGrantItem[] | null | undefined>(undefined);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    listSendGrants(grantInvoke)
      .then(setItems)
      .catch(() => setItems(null));
  }, []);
  const onRevoke = (automationId: string) =>
    void revokeSendGrant(grantInvoke, automationId).then(
      (list) => (setFailed(false), setItems(list)),
      () => setFailed(true),
    );
  if (items === undefined) return null;
  return <SendGrantsView items={items} failed={failed} onRevoke={onRevoke} />;
}

export function SendGrantsView({ items, failed, onRevoke }: { items: SendGrantItem[] | null; failed: boolean; onRevoke: (automationId: string) => void }) {
  const t = fr.prefs.tasks.grants;
  const [removing, setRemoving] = useState<SendGrantItem | null>(null);
  const label = (g: SendGrantItem) => displayText(fmt(t.item, { app: g.appName, date: new Date(g.createdAt).toLocaleDateString('fr-FR') }), 120);
  return (
    <SettingsGroup id="screen.send_grants" title={t.title} footer={t.hint}>
      {items === null && <SettingRow id="screen.send_grants_unavailable" label={t.unavailable} control={null} />}
      {items?.length === 0 && <SettingRow id="screen.send_grants_empty" label={t.empty} control={null} />}
      {items?.map((g, i) => (
        <SettingRow
          key={g.automationId}
          // By position: two grants never share an anchor (search never targets these rows).
          id={`screen.send_grant_${i}`}
          label={label(g)}
          control={
            <Button variant="destructive" onClick={() => setRemoving(g)}>
              {t.remove}
            </Button>
          }
        />
      ))}
      {failed && (
        <div>
          <p className="ui-error" role="alert">
            {t.failed}
          </p>
        </div>
      )}
      {removing && (
        <ConfirmDialog
          destructive
          title={t.removeTitle}
          body={fmt(t.removeBody, { grant: label(removing) })}
          confirmLabel={t.remove}
          onCancel={() => setRemoving(null)}
          onConfirm={() => {
            onRevoke(removing.automationId);
            setRemoving(null);
          }}
        />
      )}
    </SettingsGroup>
  );
}
