import fr from '../../i18n/fr.json';
import { SettingRow, SettingsGroup } from '../../ui/Group';

/** A panel of a step not merged yet: its group shows where it will live (filled at that merge). */
export function Awaiting({ id, title }: { id: string; title: string }) {
  return (
    <SettingsGroup title={title}>
      <SettingRow id={id} label={title} hint={fr.settings.awaiting} control={null} />
    </SettingsGroup>
  );
}
