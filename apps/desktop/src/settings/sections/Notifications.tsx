import { DailySettings } from '../../daily/DailySettings';
import fr from '../../i18n/fr.json';
import { RowSwitch, SettingRow, SettingsGroup } from '../../ui/Group';
import { useSetting } from '../useSetting';

const t = fr.calls;
/** Both on unless set to `false` (the brain's `calls.ringing`). */
const onUnlessFalse = (v: unknown) => v !== false;

/** « Appels »: Ifa announces an incoming call and answers it by voice. */
export function CallSettings() {
  const announce = useSetting<boolean>('calls.announce', onUnlessFalse);
  const answer = useSetting<boolean>('calls.answer', onUnlessFalse);
  if (announce.value === undefined || answer.value === undefined) return null;
  return (
    <SettingsGroup title={t.group}>
      <SettingRow id="notifications.calls_announce" label={t.announce} hint={t.announceHint} control={<RowSwitch rowId="notifications.calls_announce" checked={announce.value} onChange={(on) => void announce.save(on)} />} />
      <SettingRow
        id="notifications.calls_answer"
        label={t.answer}
        hint={t.answerHint}
        control={<RowSwitch rowId="notifications.calls_answer" checked={answer.value && announce.value} disabled={!announce.value} onChange={(on) => void answer.save(on)} />}
      />
    </SettingsGroup>
  );
}

/** « Notifications »: channel per source, automatic quiet, quiet apps, do not disturb, calls. */
export function Notifications() {
  return (
    <>
      <DailySettings part="notifications" />
      <CallSettings />
    </>
  );
}
