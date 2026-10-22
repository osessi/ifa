import fr from '../../i18n/fr.json';
import { ORB_EYES_KEY, ORB_REST_KEY, eyesPref, restPref, type EyeStyle, type RestPref } from '../../orb/look';
import { StatePreview } from '../../orb/StatePreview';
import { useSetting } from '../../settings/useSetting';
import { StepFrame, type Nav } from '../StepFrame';

const t = fr.setup.states;

/** « Mes états »: the settings' state preview, with the eyes and rest chosen just before. */
export function States({ nav, onNext }: { nav: Nav; onNext: () => void }) {
  const eyes = useSetting<EyeStyle>(ORB_EYES_KEY, eyesPref);
  const rest = useSetting<RestPref>(ORB_REST_KEY, restPref);
  return (
    <StepFrame title={t.title} body={t.body} nav={nav} onNext={onNext}>
      {eyes.value && rest.value && <StatePreview eyes={eyes.value} rest={rest.value} />}
    </StepFrame>
  );
}
