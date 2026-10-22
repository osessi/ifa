import fr from '../../i18n/fr.json';
import { Appearance } from '../../settings/Appearance';
import { StepFrame, type Nav } from '../StepFrame';

const t = fr.setup.look;

/** « Mon regard »: theme, accent, eyes and rest, each applied at once to the live orb above and the desktop's. */
export function Look({ nav, onNext }: { nav: Nav; onNext: () => void }) {
  return (
    <StepFrame title={t.title} body={t.body} nav={nav} onNext={onNext} top>
      <Appearance variant="setup" />
    </StepFrame>
  );
}
