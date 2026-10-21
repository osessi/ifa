import { displayText } from '../graph/text';

/** Text that came from outside Ifa: inert plain text, isolated direction, bounded length. */
export function PlainText({ value, max = 200 }: { value: string; max?: number }) {
  return (
    <bdi dir="auto" className="plain">
      {displayText(value, max)}
    </bdi>
  );
}
