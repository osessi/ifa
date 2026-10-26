import fr from '../i18n/fr.json';
import type { BandEvent } from '../band/fsm';
import type { DropPhase } from '../orb/dropLook';
import type { OrbState, VitalsMood } from '../orb/orbState';

const b = fr.demo.beats;

/** What one step of the tour shows: an orb state, a band card, or both; every text is invented. */
export interface Beat {
  id: 'orb' | 'ask' | 'notification' | 'dictation' | 'meeting' | 'web' | 'youtube' | 'drop' | 'files' | 'zone' | 'call' | 'memory' | 'legba' | 'vitals' | 'end';
  /** How long the step stays before the next one (the owner can pause or step). */
  ms: number;
  title: string;
  /** Ifa's prerecorded line. */
  say: string;
  orb: OrbState;
  mood?: VitalsMood;
  drop?: DropPhase;
  band?: BandEvent;
}

/** The scripted tour (no model, no core): what each feature looks like, with « Awa » and « Koffi ». */
export const SCRIPT: readonly Beat[] = [
  { id: 'orb', ms: 6000, title: b.orb.title, say: b.orb.say, orb: 'speaking' },
  { id: 'ask', ms: 8000, title: b.ask.title, say: b.ask.say, orb: 'speaking' },
  { id: 'notification', ms: 10000, title: b.notification.title, say: b.notification.say, orb: 'speaking' },
  {
    id: 'dictation',
    ms: 9000,
    title: b.dictation.title,
    say: b.dictation.say,
    orb: 'listening',
    band: { type: 'start', kind: 'dictation', data: { phase: 'listening' } },
  },
  {
    id: 'meeting',
    ms: 10000,
    title: b.meeting.title,
    say: b.meeting.say,
    orb: 'sleeping',
    band: { type: 'start', kind: 'meeting', data: { app: 'Zoom' } },
  },
  { id: 'web', ms: 10000, title: b.web.title, say: b.web.say, orb: 'acting' },
  { id: 'youtube', ms: 12000, title: b.youtube.title, say: b.youtube.say, orb: 'thinking' },
  { id: 'drop', ms: 6000, title: b.drop.title, say: b.drop.say, orb: 'sleeping', drop: 'accepted' },
  { id: 'files', ms: 9000, title: b.files.title, say: b.files.say, orb: 'acting' },
  { id: 'zone', ms: 8000, title: b.zone.title, say: b.zone.say, orb: 'speaking' },
  {
    id: 'call',
    ms: 8000,
    title: b.call.title,
    say: b.call.say,
    orb: 'sleeping',
    band: { type: 'start', kind: 'call', data: { caller: b.call.caller, app: 'WhatsApp' } },
  },
  { id: 'memory', ms: 9000, title: b.memory.title, say: b.memory.say, orb: 'sleeping' },
  { id: 'legba', ms: 9000, title: b.legba.title, say: b.legba.say, orb: 'confirming' },
  { id: 'vitals', ms: 7000, title: b.vitals.title, say: b.vitals.say, orb: 'sleeping', mood: 'hot' },
  { id: 'end', ms: 0, title: b.end.title, say: b.end.say, orb: 'sleeping' },
];
