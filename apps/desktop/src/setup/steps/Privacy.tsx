import fr from '../../i18n/fr.json';
import { Icon, type IconName } from '../../ui/Icon';
import { StepFrame, type Nav } from '../StepFrame';

const t = fr.setup.privacy;
const ICONS: readonly IconName[] = ['lock', 'cloud', 'hand', 'eye-off'];

/** The privacy promise, in four lines. */
export function Privacy({ nav, onNext }: { nav: Nav; onNext: () => void }) {
  return (
    <StepFrame title={t.title} nav={nav} onNext={onNext} nextLabel={t.understood}>
      <ul className="setup-promise">
        {t.lines.map((line, i) => (
          <li key={i}>
            <span className="setup-promise-icon">
              <Icon name={ICONS[i]!} size={18} />
            </span>
            <span>{line}</span>
          </li>
        ))}
      </ul>
    </StepFrame>
  );
}
