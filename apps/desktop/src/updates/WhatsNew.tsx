import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { BrandMark } from '../ui/BrandMark';
import { Button } from '../ui/Button';
import { Icon, type IconName } from '../ui/Icon';
// The running version (tauri.conf.json carries the same number).
import { version } from '../../package.json';
import notes from './notes.fr.json';
import { notesSince, sinceFromSearch, type ReleaseNote } from './whatsNewLogic';
import './whatsnew.css';

const t = fr.whatsNew;

/** Icons a note may name; anything else shows as a check. */
const NOTE_ICONS: readonly IconName[] = ['keyboard', 'mic', 'pointer', 'download', 'zap', 'shield', 'brain', 'monitor', 'hand', 'check'];
const noteIcon = (name: string): IconName => (NOTE_ICONS.includes(name as IconName) ? (name as IconName) : 'check');

const close = () => void import('@tauri-apps/api/window').then((w) => w.getCurrentWindow().close());

/** The notes of the versions after `since`, up to `current`; no window, no core. */
export function WhatsNewView({ since, current, list, onContinue }: { since: string | null; current: string; list: readonly ReleaseNote[]; onContinue: () => void }) {
  const shown = notesSince(list, since, current);
  return (
    <main className="whatsnew" aria-labelledby="whatsnew-title">
      <header className="whatsnew-head" data-tauri-drag-region>
        <BrandMark size="about" />
        <h1 id="whatsnew-title">{t.title}</h1>
        <p className="whatsnew-sub">
          {fmt(t.version, { version: current })}
          {since && <span> · {fmt(t.from, { version: since })}</span>}
        </p>
      </header>
      <div className="whatsnew-list">
        {shown.length === 0 && <p className="whatsnew-empty">{t.empty}</p>}
        {shown.map((n) => (
          <section key={n.version} aria-label={fmt(t.version, { version: n.version })}>
            {shown.length > 1 && (
              <h2 className="whatsnew-version">
                <span className="whatsnew-du" aria-hidden="true" />
                {fmt(t.version, { version: n.version })}
              </h2>
            )}
            <ul>
              {n.items.map((item) => (
                <li key={item.title}>
                  <span className="whatsnew-icon">
                    <Icon name={noteIcon(item.icon)} size={20} />
                  </span>
                  <span className="whatsnew-text">
                    <strong>{item.title}</strong>
                    <span>{item.text}</span>
                  </span>
                </li>
              ))}
            </ul>
          </section>
        ))}
      </div>
      <footer className="whatsnew-foot">
        <Button variant="primary" autoFocus onClick={onContinue}>
          {t.continue}
        </Button>
      </footer>
    </main>
  );
}

/** « Quoi de neuf » window (`?view=whatsnew&since=`), opened once by the core after an update. */
export function WhatsNew() {
  return <WhatsNewView since={sinceFromSearch(window.location.search)} current={version} list={notes} onContinue={close} />;
}
