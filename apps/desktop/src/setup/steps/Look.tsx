import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../../i18n/fr.json';
import { Orb } from '../../orb/Orb';
import { DEFAULT_EYES, EYES, ORB_EYES_KEY, eyesPref, type EyeStyle } from '../../orb/look';
import { TilePicker } from '../../ui/TilePicker';
import { StepFrame, type Nav } from '../StepFrame';

const t = fr.setup.look;
const styles = fr.settings.general.eyeStyles;

/** The orb's eyes, chosen at once: the orb above and the one on the desktop follow the choice. */
export function Look({ nav, onNext }: { nav: Nav; onNext: () => void }) {
  const [eyes, setEyes] = useState<EyeStyle>(DEFAULT_EYES);
  useEffect(() => {
    invoke<unknown>('settings_get', { key: ORB_EYES_KEY })
      .then((v) => setEyes(eyesPref(v)))
      .catch(() => undefined);
  }, []);
  const choose = (v: EyeStyle) => {
    setEyes(v);
    void invoke('setup_set', { key: ORB_EYES_KEY, value: v }).catch(() => undefined);
  };
  return (
    <StepFrame
      title={t.title}
      body={t.body}
      nav={nav}
      onNext={onNext}
      hero={
        <div className="setup-orb">
          <Orb state="sleeping" label={t.orbLabel} hint="" eyes={eyes} onDragStart={() => undefined} onContextMenu={() => undefined} />
        </div>
      }
    >
      <TilePicker
        shape="tile"
        label={t.label}
        value={eyes}
        onChange={choose}
        options={EYES.map((e) => ({ value: e, label: styles[e], preview: <Orb state="sleeping" label={styles[e]} eyes={e} rest="still" decorative /> }))}
      />
    </StepFrame>
  );
}
