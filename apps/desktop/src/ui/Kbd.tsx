import { shortcutLabel } from '../agent/modelSettingsLogic';

/** A keyboard shortcut (`CommandOrControl+Shift+Space`) as the Mac shows it. */
export function Kbd({ shortcut }: { shortcut: string }) {
  return <kbd className="ui-kbd">{shortcutLabel(shortcut)}</kbd>;
}
