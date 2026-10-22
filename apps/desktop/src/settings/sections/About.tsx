import fr from '../../i18n/fr.json';
import { SettingRow, SettingsGroup } from '../../ui/Group';
import { Wordmark } from '../../ui/Wordmark';
// The app's version (tauri.conf.json carries the same number).
import { version } from '../../../package.json';

/** « À propos »: version, no data collected, open-source licences. */
export function About() {
  const t = fr.settings.about;
  return (
    <>
      <div className="about-head">
        <Wordmark size={28} />
      </div>
      <SettingsGroup>
        <SettingRow id="about.version" label={t.versionLabel} control={<span className="row-value">{version}</span>} />
        <SettingRow id="about.privacy" label={t.privacy} hint={t.privacyHint} control={null} />
        <SettingRow id="about.licences" label={t.licences} hint={t.licencesHint} control={null} />
      </SettingsGroup>
    </>
  );
}
