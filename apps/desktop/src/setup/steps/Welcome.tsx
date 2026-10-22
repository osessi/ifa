import { useState } from 'react';
import fr from '../../i18n/fr.json';
import { Orb } from '../../orb/Orb';
import { Icon, type IconName } from '../../ui/Icon';
import { StepFrame, type Nav } from '../StepFrame';

const t = fr.setup.welcome;
const ICONS: readonly IconName[] = ['mic', 'pointer', 'lock'];

/** First screen: the live orb says hello and tells what Ifa is, in three lines. */
export function Welcome({ nav, onNext }: { nav: Nav; onNext: () => void }) {
  const [hover, setHover] = useState(false);
  return (
    <StepFrame
      title={t.title}
      nav={nav}
      onNext={onNext}
      nextLabel={t.start}
      hero={
        <div className="setup-orb" onMouseEnter={() => setHover(true)} onMouseLeave={() => setHover(false)}>
          <Orb state={hover ? 'listening' : 'sleeping'} label={t.orbLabel} hint="" onDragStart={() => undefined} onContextMenu={() => undefined} />
        </div>
      }
    >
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
