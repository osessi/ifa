import { useEffect, useState, type CSSProperties } from 'react';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import fr from '../i18n/fr.json';
import { isIcon } from '../band/fsm';
import { Icon } from '../ui/Icon';
import { PlainText } from '../ui/PlainText';
import { ACCEPTED_MS, nextDropPhase, type DropSignal } from './dropLook';
import type { OrbInput } from './Orb';

/** A file the owner just gave the orb: its system icon (if the core could read it) and where it was let go. */
export interface Gift {
  icon: string | null;
  /** Drop point in the orb window, logical px. */
  x: number;
  y: number;
  /** Changes for each drop, so the gulp plays again. */
  id: number;
}

/**
 * Over the orb: the given file flying into its mouth (from the drop point to just under the eyes,
 * shrinking, `SUCK_START` → `SUCK_END` of `dropLook`), then a small chip saying what Ifa did.
 * With reduced motion the file simply fades where it was dropped.
 */
export function DropLayer({ gift, chip, size }: { gift: Gift | null; chip: string | null; size?: number }) {
  // The orb window's own size (the gallery's frame passes its own).
  const host = size ? { w: size, h: size } : { w: window.innerWidth, h: window.innerHeight };
  return (
    <>
      {gift && (
        <span
          key={gift.id}
          className="orb-gift"
          aria-hidden="true"
          style={{ '--from-x': `${gift.x - host.w / 2}px`, '--from-y': `${gift.y - host.h / 2}px` } as CSSProperties}
        >
          {gift.icon ? <img src={gift.icon} alt="" draggable={false} /> : <Icon name="file" size={28} />}
        </span>
      )}
      {chip && (
        <span className="orb-chip" role="status">
          <Icon name="check" size={12} />
          <PlainText value={chip} max={40} />
        </span>
      )}
    </>
  );
}

/** How long the chip stays after the gulp. */
export const CHIP_MS = 2600;

const SIGNALS: readonly DropSignal[] = ['started', 'ended', 'hover', 'leave', 'accepted', 'refused'];
const num = (v: unknown, fallback: number) => (typeof v === 'number' && Number.isFinite(v) ? Math.max(-400, Math.min(400, v)) : fallback);

/**
 * The orb window's side of a file drop: the core's `drag-file` (a file is dragged anywhere) and
 * `drop-zone` (over the orb, let go, taken or refused) drive `input.drop`; a taken file flies in,
 * then a chip says so (`orb-chip` later says what Ifa did with it: memorised, filed…).
 */
export function useOrbDrop(input: OrbInput): { zone: 'open' | 'hover' | null; gift: Gift | null; chip: string | null } {
  const [zone, setZone] = useState<'open' | 'hover' | null>(null);
  const [gift, setGift] = useState<Gift | null>(null);
  const [chip, setChip] = useState<string | null>(null);

  useEffect(() => {
    const win = getCurrentWebviewWindow();
    const signal = (sig: DropSignal) => {
      const cur = input.drop ?? 'idle';
      const next = nextDropPhase(cur, sig);
      if (next !== cur || sig === 'accepted' || sig === 'refused') {
        input.drop = next;
        input.dropAt = performance.now();
        input.wake();
      }
      setZone(next === 'open' || next === 'hover' ? next : null);
    };
    const phase = (p: unknown): DropSignal | null => {
      const v = (p as { phase?: unknown } | null)?.phase;
      return SIGNALS.includes(v as DropSignal) ? (v as DropSignal) : null;
    };
    const offDrag = win.listen('drag-file', (e) => {
      const sig = phase(e.payload);
      if (sig === 'started' || sig === 'ended') signal(sig);
    });
    const offZone = win.listen('drop-zone', (e) => {
      const sig = phase(e.payload);
      if (!sig || sig === 'started' || sig === 'ended') return;
      if (sig === 'accepted') {
        const p = e.payload as { icon?: unknown; x?: unknown; y?: unknown };
        setGift({ icon: isIcon(p.icon) ? p.icon : null, x: num(p.x, 80), y: num(p.y, 20), id: performance.now() });
        setChip(fr.orb.drop.given);
      }
      signal(sig);
    });
    const offChip = win.listen('orb-chip', (e) => {
      const text = (e.payload as { text?: unknown } | null)?.text;
      if (typeof text === 'string' && text.trim()) setChip(text);
    });
    return () => {
      for (const off of [offDrag, offZone, offChip]) void off.then((f) => f());
    };
  }, [input]);

  // The flying file is gone once the gulp is over; the chip a little later.
  useEffect(() => {
    if (!gift) return;
    const id = window.setTimeout(() => setGift(null), ACCEPTED_MS);
    return () => window.clearTimeout(id);
  }, [gift]);
  useEffect(() => {
    if (!chip) return;
    const id = window.setTimeout(() => setChip(null), CHIP_MS);
    return () => window.clearTimeout(id);
  }, [chip]);

  return { zone, gift, chip };
}
