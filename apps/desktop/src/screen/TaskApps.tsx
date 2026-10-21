import { useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../i18n/fr.json';
import {
  BANNER_APPS,
  createSaver,
  RECAP_SCREENS,
  TASK_KEYS,
  taskSettingsFromRaw,
  WHATSAPP_CLIENTS,
  withBanner,
  type RecapScreen,
  type TaskSettings,
  type WhatsappClient,
} from './taskAppsStore';

type Update = (s: TaskSettings) => TaskSettings;
const FIELDS = Object.keys(TASK_KEYS) as (keyof typeof TASK_KEYS)[];

const readAll = async (): Promise<TaskSettings> => {
  const values = await Promise.all(FIELDS.map((f) => invoke<unknown>('settings_get', { key: TASK_KEYS[f] })));
  return taskSettingsFromRaw(Object.fromEntries(FIELDS.map((f, i) => [TASK_KEYS[f], values[i]])));
};

/** « Applications » section: how Ifa uses Gmail and WhatsApp. */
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
      <section className="group">
        <h3>{fr.prefs.tasks.title}</h3>
        <p className="note note-warn">{fr.prefs.tasks.unavailable}</p>
      </section>
    );
  }
  return <TaskAppsView settings={settings} failed={failed} onChange={onChange} />;
}

export function TaskAppsView({ settings, failed, onChange }: { settings: TaskSettings; failed: boolean; onChange: (u: Update) => void }) {
  const t = fr.prefs.tasks;
  return (
    <section className="group">
      <h3>{t.title}</h3>
      <p className="hint">{t.hint}</p>
      <label>
        {t.whatsapp.title}
        <select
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
      </label>
      <label>
        {t.recap.title}
        <select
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
      </label>
      <label className="check">
        <input
          type="checkbox"
          checked={settings.voiceConfirm}
          onChange={(e) => {
            const on = e.target.checked;
            onChange((s) => ({ ...s, voiceConfirm: on }));
          }}
        />
        <span>{t.voice.title}</span>
      </label>
      <p className="hint">{t.voice.hint}</p>
      <h4>{t.banners.title}</h4>
      {BANNER_APPS.map((app) => (
        <label key={app} className="check">
          <input
            type="checkbox"
            checked={settings.banners[app]}
            onChange={(e) => {
              const on = e.target.checked;
              onChange((s) => ({ ...s, banners: withBanner(s.banners, app, on) }));
            }}
          />
          <span>{t.banners[app]}</span>
        </label>
      ))}
      <p className="hint">{t.banners.note}</p>
      <p className="hint">{t.privacy}</p>
      {failed && <p className="note-error">{fr.prefs.saveFailed}</p>}
    </section>
  );
}
