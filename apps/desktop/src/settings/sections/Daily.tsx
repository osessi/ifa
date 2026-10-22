import { DailySettings } from '../../daily/DailySettings';

/** « Quotidien »: home city, greeting, recap, calendar, reminders (the first name is in « Général »). */
export function Daily() {
  return <DailySettings part="daily" />;
}
