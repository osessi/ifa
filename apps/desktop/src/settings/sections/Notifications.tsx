import { DailySettings } from '../../daily/DailySettings';

/** « Notifications »: channel per source, automatic quiet, quiet apps, do not disturb. */
export function Notifications() {
  return <DailySettings part="notifications" />;
}
