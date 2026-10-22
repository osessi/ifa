import { displayText } from '../graph/text';

/**
 * Text that came from outside Ifa: inert plain text, isolated direction, bounded length (`Infinity`: never cut).
 * `multiline` keeps the line breaks (each line cleaned on its own) for answers shown with `pre-wrap`.
 */
export function PlainText({ value, max = 200, multiline = false }: { value: string; max?: number; multiline?: boolean }) {
  return (
    <bdi dir="auto" className="plain">
      {multiline ? value.split('\n').map((line) => displayText(line, max)).join('\n') : displayText(value, max)}
    </bdi>
  );
}
