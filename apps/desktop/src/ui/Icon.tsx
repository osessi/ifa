import {
  AudioLines,
  Ban,
  Bell,
  Brain,
  Check,
  ChevronRight,
  Cloud,
  Cpu,
  Download,
  EyeOff,
  File,
  Fingerprint,
  Hand,
  Info,
  Keyboard,
  Laptop,
  Lock,
  Mic,
  Monitor,
  MousePointerClick,
  Moon,
  Phone,
  PhoneOff,
  Play,
  Puzzle,
  Search,
  Settings,
  Shield,
  Sun,
  Waypoints,
  X,
  Zap,
  type LucideIcon,
} from 'lucide-react';

const ICONS = {
  settings: Settings,
  mic: Mic,
  cpu: Cpu,
  bell: Bell,
  brain: Brain,
  zap: Zap,
  monitor: Monitor,
  shield: Shield,
  puzzle: Puzzle,
  info: Info,
  search: Search,
  check: Check,
  x: X,
  'chevron-right': ChevronRight,
  download: Download,
  fingerprint: Fingerprint,
  sun: Sun,
  moon: Moon,
  lock: Lock,
  cloud: Cloud,
  hand: Hand,
  'eye-off': EyeOff,
  pointer: MousePointerClick,
  laptop: Laptop,
  ban: Ban,
  waypoints: Waypoints,
  play: Play,
  keyboard: Keyboard,
  file: File,
  phone: Phone,
  'phone-off': PhoneOff,
  'audio-lines': AudioLines,
} satisfies Record<string, LucideIcon>;

export type IconName = keyof typeof ICONS;

/** A Lucide icon; decorative (hidden from assistive tech) unless it has a `label`. */
export function Icon({ name, label, size = 16 }: { name: IconName; label?: string; size?: number }) {
  const Glyph = ICONS[name];
  return label ? (
    <Glyph className="ui-icon" size={size} strokeWidth={1.75} role="img" aria-label={label} />
  ) : (
    <Glyph className="ui-icon" size={size} strokeWidth={1.75} aria-hidden="true" />
  );
}
