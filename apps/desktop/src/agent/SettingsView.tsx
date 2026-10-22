import { useEffect, useState, type KeyboardEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { DailySettings } from '../daily/DailySettings';
import { SourcesSettings } from '../daily/SourcesSettings';
import { VoiceSettings } from '../voice/VoiceSettings';
import { Credentials } from '../screen/Credentials';
import { DeniedSites, MaxSteps } from '../screen/DeniedSites';
import { PermissionsPanel } from '../screen/PermissionsPanel';
import { TaskApps } from '../screen/TaskApps';
import { MemorySettings } from '../memory/MemorySettings';
import { ModelSettings } from './ModelSettings';
import { TriggerSettings } from '../triggers/TriggerSettings';
import { ModulesSettings } from '../modules/ModulesSettings';
import { shortcutFromKey, shortcutLabel } from './modelSettingsLogic';

type Tab = 'models' | 'voice' | 'daily' | 'memory' | 'triggers' | 'modules' | 'general' | 'screen' | 'security';
const TABS: readonly Tab[] = ['models', 'voice', 'daily', 'memory', 'triggers', 'modules', 'general', 'screen', 'security'];
const DEFAULT_SHORTCUT = 'CommandOrControl+Shift+Space';

function ShortcutField() {
  const [current, setCurrent] = useState(DEFAULT_SHORTCUT);
  const [recording, setRecording] = useState(false);
  const [error, setError] = useState(false);
  useEffect(() => {
    invoke<unknown>('settings_get', { key: 'agent.text_shortcut' })
      .then((v) => typeof v === 'string' && setCurrent(v))
      .catch(() => undefined);
  }, []);
  const onKeyDown = async (e: KeyboardEvent<HTMLButtonElement>) => {
    if (!recording) return;
    e.preventDefault();
    if (e.key === 'Escape') return setRecording(false);
    if (['Shift', 'Control', 'Alt', 'Meta'].includes(e.key)) return;
    const next = shortcutFromKey(e.nativeEvent);
    setRecording(false);
    if (!next) return setError(true);
    try {
      await invoke('agent_shortcut_set', { shortcut: next });
      setCurrent(next);
      setError(false);
    } catch {
      setError(true);
    }
  };
  return (
    <section className="group">
      <h3>{fr.prefs.shortcut.title}</h3>
      <p className="hint">{fr.prefs.shortcut.hint}</p>
      <div className="inline-form">
        <kbd className="shortcut">{shortcutLabel(current)}</kbd>
        <button
          type="button"
          className="btn"
          aria-pressed={recording}
          onClick={() => {
            setError(false);
            setRecording((r) => !r);
          }}
          onKeyDown={(e) => void onKeyDown(e)}
          onBlur={() => setRecording(false)}
        >
          {recording ? fr.prefs.shortcut.recording : fr.prefs.shortcut.record}
        </button>
      </div>
      {error && <p className="note note-error">{fr.prefs.shortcut.invalid}</p>}
    </section>
  );
}

function AutostartField() {
  const [enabled, setEnabled] = useState<boolean | null>(null);
  useEffect(() => {
    invoke<unknown>('settings_get', { key: 'app.autostart' })
      .then((v) => setEnabled(v !== false))
      .catch(() => undefined);
  }, []);
  if (enabled === null) return null;
  return (
    <section className="group">
      <label className="check">
        <input
          type="checkbox"
          checked={enabled}
          onChange={(e) => {
            const next = e.target.checked;
            void invoke('set_autostart', { enabled: next })
              .then(() => setEnabled(next))
              .catch(() => undefined);
          }}
        />
        <span>{fr.settings.autostart.label}</span>
      </label>
    </section>
  );
}

function DeniedApps() {
  const [applied, setApplied] = useState<string[] | null | undefined>(undefined);
  const [text, setText] = useState('');
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    invoke<string[] | null>('denied_apps_get')
      .then((ids) => {
        setApplied(ids);
        setText((ids ?? []).join('\n'));
      })
      .catch(() => setApplied(null));
  }, []);
  const save = async () => {
    const entries = text
      .split('\n')
      .map((l) => l.trim())
      .filter(Boolean);
    try {
      const ids = await invoke<string[]>('denied_apps_set', { entries });
      setApplied(ids);
      setText(ids.join('\n'));
      setFailed(false);
    } catch {
      setFailed(true);
    }
  };
  return (
    <section className="group" id="denied-apps">
      <h3>{fr.prefs.denied.title}</h3>
      <p className="hint">{fr.prefs.denied.hint}</p>
      {applied === null && <p className="note note-warn">{fr.prefs.denied.unavailable}</p>}
      <textarea rows={6} value={text} spellCheck={false} aria-label={fr.prefs.denied.title} onChange={(e) => setText(e.target.value)} />
      <div className="actions actions-start">
        <button type="button" className="btn btn-primary" onClick={() => void save()}>
          {fr.prefs.save}
        </button>
        {failed && <span className="note-error">{fr.prefs.saveFailed}</span>}
      </div>
      {applied && <p className="hint">{fmt(fr.prefs.denied.applied, { ids: applied.length ? applied.join(', ') : fr.prefs.denied.none })}</p>}
    </section>
  );
}

/** Fenêtre des réglages (ouverte par clic droit sur l'orbe, ou à l'accueil). */
export function SettingsView() {
  const [tab, setTab] = useState<Tab>('models');
  return (
    <div className="prefs">
      <header className="prefs-titlebar" data-tauri-drag-region>
        <span data-tauri-drag-region>{fr.prefs.title}</span>
      </header>
      <nav className="tabs" role="tablist" aria-label={fr.prefs.title}>
        {TABS.map((t) => (
          <button key={t} type="button" role="tab" id={`tab-${t}`} aria-selected={tab === t} aria-controls={`panel-${t}`} onClick={() => setTab(t)}>
            {fr.prefs.tabs[t]}
          </button>
        ))}
      </nav>
      <main className="prefs-body" role="tabpanel" id={`panel-${tab}`} aria-labelledby={`tab-${tab}`}>
        {tab === 'models' && <ModelSettings />}
        {tab === 'voice' && <VoiceSettings />}
        {tab === 'daily' && <DailySettings />}
        {tab === 'memory' && <MemorySettings />}
        {tab === 'triggers' && <TriggerSettings />}
        {tab === 'modules' && <ModulesSettings />}
        {tab === 'general' && (
          <>
            <ShortcutField />
            <AutostartField />
          </>
        )}
        {tab === 'screen' && (
          <>
            <PermissionsPanel />
            <DeniedSites />
            <MaxSteps />
            <TaskApps />
            <Credentials />
          </>
        )}
        {tab === 'security' && (
          <>
            <SourcesSettings />
            <DeniedApps />
          </>
        )}
      </main>
    </div>
  );
}
