import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import type { VoiceDisabledReason, VoiceEvent, VoiceStateName } from '@ifa/protocol';
import fr from '../i18n/fr.json';

/** Reply of `voice_status`. Mirrors `VoiceStatus` in `src-tauri/src/voice.rs`. */
interface VoiceStatus {
  state: VoiceStateName;
  reason?: VoiceDisabledReason;
  enrolled: boolean;
  mic: 'notDetermined' | 'restricted' | 'denied' | 'authorized';
  modelsCommand?: string;
  enrolling: boolean;
  wakeModelRefused?: boolean;
}

interface VoiceInfo {
  id: string;
  name: string;
  lang: string;
  quality: 'default' | 'enhanced' | 'premium';
}

const t = fr.voice.settings;
const DEFAULT_SHORTCUT = 'Alt+Shift+Space';

async function setting<T>(key: string, fallback: T): Promise<T> {
  try {
    const v = await invoke<unknown>('settings_get', { key });
    return (v ?? fallback) as T;
  } catch {
    return fallback;
  }
}

/** Onglet « Voix » de la fenêtre des réglages. */
export function VoiceSettings() {
  const [status, setStatus] = useState<VoiceStatus | null>(null);
  const [voices, setVoices] = useState<VoiceInfo[]>([]);
  const [voice, setVoice] = useState('');
  const [greeting, setGreeting] = useState(true);
  const [shortcut, setShortcut] = useState(DEFAULT_SHORTCUT);
  const [shortcutError, setShortcutError] = useState(false);

  const refresh = useCallback(() => {
    void invoke<VoiceStatus>('voice_status').then(setStatus);
  }, []);

  useEffect(() => {
    refresh();
    void invoke<VoiceInfo[]>('voice_list_voices').then(setVoices);
    void setting<string>('voice.tts_voice_id', '').then((v) => setVoice(typeof v === 'string' ? v : ''));
    void setting<boolean>('voice.greeting', true).then((v) => setGreeting(v !== false));
    void setting<string>('voice.ptt_shortcut', DEFAULT_SHORTCUT).then((v) =>
      setShortcut(typeof v === 'string' ? v : DEFAULT_SHORTCUT),
    );
    // Scoped to this window (the core sends it state changes only); the status is fetched
    // again only when the voice state changes.
    const unlisten = getCurrentWebviewWindow().listen<VoiceEvent>('voice-event', (e) => {
      if (e.payload.kind === 'state') refresh();
    });
    return () => void unlisten.then((f) => f());
  }, [refresh]);

  const chooseVoice = (id: string) => {
    setVoice(id);
    void invoke('voice_set_voice', { id });
  };
  const toggleGreeting = (on: boolean) => {
    setGreeting(on);
    void invoke('settings_set', { key: 'voice.greeting', value: on });
  };
  const saveShortcut = async () => {
    try {
      await invoke('voice_set_ptt_shortcut', { shortcut });
      setShortcutError(false);
    } catch {
      setShortcutError(true);
    }
  };

  return (
    <div className="panel">
      {status && (
        <p className="muted">
          {status.state === 'disabled' && status.reason ? fr.voice.disabled[status.reason] : t.status[status.state]}
        </p>
      )}
      {status?.reason === 'modelsMissing' && status.modelsCommand && (
        <>
          <p>{t.modelsMissing}</p>
          <code className="command">{status.modelsCommand}</code>
        </>
      )}
      {status?.reason === 'engineUnavailable' && <p>{t.engineUnavailable}</p>}
      {status?.wakeModelRefused && <p>{t.wakeModelRefused}</p>}
      {status?.reason === 'profileUnreadable' && (
        <p>
          {t.profileUnreadable}{' '}
          <button onClick={() => void invoke('voice_retry_mic')}>{t.retryProfile}</button>
        </p>
      )}
      {status?.reason === 'micUnavailable' && (
        <p>
          <button onClick={() => void invoke('voice_retry_mic')}>{t.retryMic}</button>{' '}
          <button onClick={() => void invoke('voice_open_mic_settings')}>{t.openMicSettings}</button>
        </p>
      )}
      {/* An unreadable profile may still hold a voiceprint: no silent invitation to enrol. */}
      {status?.reason !== 'profileUnreadable' && (
        <p>
          <button onClick={() => void invoke('voice_open_enroll')}>{status?.enrolled ? t.reenroll : t.enroll}</button>
        </p>
      )}

      <label>
        {t.voice}
        <select value={voice} onChange={(e) => chooseVoice(e.target.value)}>
          <option value="">{t.defaultVoice}</option>
          {voices.map((v) => (
            <option key={v.id} value={v.id}>
              {`${v.name} (${v.lang})`}
            </option>
          ))}
        </select>
      </label>
      <button onClick={() => void invoke('voice_say', { text: t.testPhrase })}>{t.test}</button>

      <label className="row">
        <input type="checkbox" checked={greeting} onChange={(e) => toggleGreeting(e.target.checked)} />
        {t.greeting}
      </label>

      <label>
        {t.shortcut}
        <input value={shortcut} onChange={(e) => setShortcut(e.target.value)} spellCheck={false} />
      </label>
      <button onClick={() => void saveShortcut()}>{t.shortcutSave}</button>
      {shortcutError && <p className="warn">{t.shortcutInvalid}</p>}
    </div>
  );
}
