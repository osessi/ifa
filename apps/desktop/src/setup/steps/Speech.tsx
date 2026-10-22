import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../../i18n/fr.json';
import { fmt } from '../../i18n/format';
import { Button } from '../../ui/Button';
import { Icon } from '../../ui/Icon';
import { StepFrame, type Nav } from '../StepFrame';

const t = fr.setup.speech;
const v = fr.voice.settings;

/** A system voice, as `voice_list_voices` lists it. */
interface VoiceInfo {
  id: string;
  name: string;
  lang: string;
}

/** The voices offered: the French ones of this Mac, else all of them; the system default first. */
export function voiceChoices(all: readonly VoiceInfo[]): VoiceInfo[] {
  const french = all.filter((x) => x.lang.toLowerCase().startsWith('fr'));
  return [{ id: '', name: v.defaultVoice, lang: '' }, ...(french.length ? french : all)];
}

/** « Ma voix »: the voice Ifa speaks with, each one heard with its play button (which also chooses it). */
export function Speech({ nav, onNext }: { nav: Nav; onNext: () => void }) {
  const [voices, setVoices] = useState<VoiceInfo[] | null>(null);
  const [chosen, setChosen] = useState('');
  const [mute, setMute] = useState(false);

  useEffect(() => {
    invoke<VoiceInfo[]>('voice_list_voices')
      .then((list) => setVoices(Array.isArray(list) ? list : []))
      .catch(() => setVoices([]));
    invoke<unknown>('settings_get', { key: 'voice.tts_voice_id' })
      .then((id) => typeof id === 'string' && setChosen(id))
      .catch(() => undefined);
  }, []);

  const choose = (id: string) => invoke('voice_set_voice', { id }).then(() => setChosen(id));
  const play = (id: string) =>
    void choose(id)
      .then(() => invoke('voice_say', { text: v.testPhrase }))
      .then(
        () => setMute(false),
        () => setMute(true),
      );
  const list = voices ? voiceChoices(voices) : [];

  return (
    <StepFrame title={t.title} body={t.body} nav={nav} onNext={onNext} top>
      {voices && (
        <div className="setup-voices" role="radiogroup" aria-label={t.listLabel}>
          {list.map((x) => (
            <div key={x.id} className="setup-voice">
              <label className="setup-voice-name">
                <input type="radio" name="setup-voice" checked={chosen === x.id} onChange={() => void choose(x.id).catch(() => setMute(true))} />
                <span>{x.name}</span>
                {x.lang && <span className="ui-hint">{x.lang}</span>}
              </label>
              <Button variant="plain" size="small" aria-label={fmt(t.play, { name: x.name })} onClick={() => play(x.id)}>
                <Icon name="play" size={14} />
              </Button>
            </div>
          ))}
        </div>
      )}
      {voices && list.length === 1 && <p className="ui-hint">{t.empty}</p>}
      {mute && (
        <p className="ui-error" role="alert">
          {t.sayFailed}
        </p>
      )}
    </StepFrame>
  );
}
