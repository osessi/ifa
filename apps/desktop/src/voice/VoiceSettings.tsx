import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import type { VoiceDisabledReason, VoiceEvent, VoiceStateName } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { Badge } from '../ui/Badge';
import { Button } from '../ui/Button';
import { SettingRow, SettingsGroup } from '../ui/Group';
import { VoicePack } from './VoicePack';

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
const s = fr.settings.voice;

/** « Voix » section of the settings: Ifa's voice, wake name, voiceprint, voice pack, micro, sounds. */
export function VoiceSettings() {
  const [status, setStatus] = useState<VoiceStatus | null>(null);
  const [voices, setVoices] = useState<VoiceInfo[]>([]);
  const [voice, setVoice] = useState('');
  const [earcons, setEarcons] = useState<boolean | null>(null);

  const refresh = useCallback(() => {
    void invoke<VoiceStatus>('voice_status')
      .then(setStatus)
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    refresh();
    void invoke<VoiceInfo[]>('voice_list_voices')
      .then(setVoices)
      .catch(() => undefined);
    void invoke<unknown>('settings_get', { key: 'voice.tts_voice_id' })
      .then((v) => setVoice(typeof v === 'string' ? v : ''))
      .catch(() => undefined);
    void invoke<unknown>('settings_get', { key: 'voice.earcons' })
      .then((v) => setEarcons(v !== false))
      .catch(() => setEarcons(true));
    // Scoped to this window (the core sends it state changes only); the status is fetched
    // again only when the voice state changes.
    const unlisten = getCurrentWebviewWindow().listen<VoiceEvent>('voice-event', (e) => {
      if (e.payload.kind === 'state') refresh();
    });
    return () => void unlisten.then((f) => f());
  }, [refresh]);

  const chooseVoice = (id: string) => {
    setVoice(id);
    void invoke('voice_set_voice', { id }).catch(() => undefined);
  };
  const toggleEarcons = () => {
    const on = !earcons;
    void invoke('voice_set_earcons', { on })
      .then(() => setEarcons(on))
      .catch(() => undefined);
  };

  const stateText = status && (status.state === 'disabled' && status.reason ? fr.voice.disabled[status.reason] : t.status[status.state]);
  const problem =
    status?.reason === 'engineUnavailable'
      ? t.engineUnavailable
      : status?.wakeModelRefused
        ? t.wakeModelRefused
        : status?.reason === 'profileUnreadable'
          ? t.profileUnreadable
          : null;

  return (
    <div className="prefs-page">
      {stateText && (
        <p className="settings-status" role="status">
          {stateText}
        </p>
      )}
      {problem && (
        <p className="note note-warn">
          {problem}{' '}
          {status?.reason === 'profileUnreadable' && (
            <Button variant="plain" size="small" onClick={() => void invoke('voice_retry_mic').catch(() => undefined)}>
              {t.retryProfile}
            </Button>
          )}
        </p>
      )}

      <SettingsGroup>
        <SettingRow
          id="voice.voice"
          label={t.voice}
          control={
            <span className="row-controls">
              <select value={voice} aria-labelledby="voice.voice-label" onChange={(e) => chooseVoice(e.target.value)}>
                <option value="">{t.defaultVoice}</option>
                {voices.map((v) => (
                  <option key={v.id} value={v.id}>
                    {`${v.name} (${v.lang})`}
                  </option>
                ))}
              </select>
              <Button variant="secondary" onClick={() => void invoke('voice_say', { text: t.testPhrase }).catch(() => undefined)}>
                {t.test}
              </Button>
            </span>
          }
        />
        {/* Read-only for now: the wake model is trained for « Ifa ». */}
        <SettingRow id="voice.wake_name" label={s.wakeName} hint={`${s.wakeAlias} ${s.wakeLater}`} control={<span className="row-value">{s.wakeNameValue}</span>} />
      </SettingsGroup>

      <SettingsGroup>
        {/* An unreadable profile may still hold a voiceprint: no silent invitation to enrol. */}
        <SettingRow
          id="voice.enroll"
          label={s.voiceprint}
          hint={status ? (status.enrolled ? s.enrolled : s.notEnrolled) : undefined}
          control={
            status?.reason !== 'profileUnreadable' && (
              <Button variant="secondary" onClick={() => void invoke('voice_open_enroll').catch(() => undefined)}>
                {status?.enrolled ? t.reenroll : t.enroll}
              </Button>
            )
          }
        />
        <SettingRow
          id="voice.mic"
          label={s.mic}
          hint={status?.reason === 'micUnavailable' ? s.micUnavailable : undefined}
          control={
            status && (
              <span className="row-controls">
                <Badge tone={status.mic === 'authorized' ? 'ok' : status.mic === 'notDetermined' ? 'neutral' : 'warn'}>{s.micStates[status.mic]}</Badge>
                {status.reason === 'micUnavailable' && (
                  <Button variant="secondary" onClick={() => void invoke('voice_retry_mic').catch(() => undefined)}>
                    {t.retryMic}
                  </Button>
                )}
                {(status.mic === 'denied' || status.mic === 'restricted') && (
                  <Button variant="secondary" onClick={() => void invoke('voice_open_mic_settings').catch(() => undefined)}>
                    {s.micOpen}
                  </Button>
                )}
              </span>
            )
          }
        />
      </SettingsGroup>

      <VoicePack />

      <SettingsGroup title={s.sounds}>
        <SettingRow
          id="voice.earcons"
          label={s.earcons}
          hint={s.earconsHint}
          control={
            earcons !== null && <button type="button" role="switch" className="ui-switch" aria-checked={earcons} aria-labelledby="voice.earcons-label" onClick={toggleEarcons} />
          }
        />
      </SettingsGroup>
    </div>
  );
}
