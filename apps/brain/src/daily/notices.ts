import { dailyIdSchema, epochMsSchema, type Alert, type DailyEvent, type DndState, type ReminderChannel } from '@ifa/protocol';
import { z } from 'zod';
import { appendAudit } from '../audit/log.js';
import type { Db } from '../db/open.js';
import { speakTemplate, type SpokenText } from '../legba/speech.js';
import { sourcePolicy } from '../legba/sources.js';
import { detectSuspicious } from '../legba/suspicious.js';
import { log } from '../log.js';
import type { CoreClient, SettingsReader } from '../tools/types.js';
import {
  BURST_SPOKEN_FR,
  BURST_TITLE_FR,
  FOLLOWUP_GENERIC_FR,
  FOLLOWUP_SPOKEN_FR,
  LATE_PREFIX_FR,
  NOTICE_SPOKEN_FR,
  PREALERT_SPOKEN_FR,
  REMINDER_GENERIC_FR,
  REMINDER_SPOKEN_FR,
  SOURCE_LABELS_FR,
} from './phrases.fr.js';
import { isActive, type AlertSpec } from './reminders.js';
import { cleanText, getReminder, insertNotice, setNoticeRouted } from './repo.js';

// Where alerts and notices go: a card, a spoken template, held for the recap, or held until the moment is quiet.

const MIN = 60_000;
/** Held deliveries are re-probed this often, and only while something is held. */
export const QUIET_REPROBE_MS = MIN;
export const LATE_GRACE_MS = 2 * MIN;
/** More deliveries than this at once (after a long sleep or quiet moment) become one card. */
export const BURST_MAX = 3;
/** How long an unverified short answer may still answer the last spoken question. */
export const ANSWER_WINDOW_MS = 2 * MIN;
const QUIET_PROBE_TIMEOUT_MS = 5_000;
const SPOKEN_TITLE_MAX = 120;
const SENDER_MAX = 40;

export type NoticeChannel = 'voice' | 'bubble' | 'recap' | 'off';
export type NoticeRoute = 'voice' | 'bubble' | 'held' | 'dropped';

/** Unlisted sources go to the recap. */
export const DEFAULT_NOTICE_CHANNELS: Readonly<Record<string, NoticeChannel>> = {
  ifa: 'voice',
  calendar: 'voice',
  gmail: 'voice',
  whatsapp: 'bubble',
  messages: 'bubble',
};

const noticeSchema = z.object({
  id: dailyIdSchema,
  source: z.string().regex(/^[a-z_]{1,32}$/),
  at: epochMsSchema,
  importance: z.enum(['important', 'normal']),
  title: z.string(),
  body: z.string().nullable(),
  sender: z.string().nullable(),
  speechUnsafe: z.boolean(),
});
/** An external notice (step 5 submits them). Title, body and sender are shown only, never read aloud as is. */
export type Notice = z.infer<typeof noticeSchema>;

export type AlertInput = AlertSpec & { speech: 'title' | 'generic' | 'none'; channel: ReminderChannel; speechUnsafe: boolean };

export interface DelivererDeps {
  db: Db;
  settings: SettingsReader;
  core: CoreClient;
  emit: (ev: DailyEvent) => void;
  speak: (t: SpokenText, opts?: { listenAfter?: boolean }) => void;
  /** Voice on and the owner enrolled. */
  voiceEnabled: () => boolean;
  now: () => number;
  setTimer?: typeof setTimeout;
  clearTimer?: typeof clearTimeout;
}

type Item =
  | { kind: 'alert'; a: AlertInput; queuedAt: number }
  | { kind: 'notice'; n: Notice; wantsVoice: boolean; queuedAt: number; settle?: (r: NoticeRoute) => void };

interface Probe {
  /** Hold everything: no card, no voice. */
  auto: DndState['auto'];
  /** The probe answered; when it fails a card is still shown, but nothing is spoken. */
  voiceOk: boolean;
}

/** Trimmed, one line, at most 40 characters; null when empty or when it reads like an instruction. */
export function sanitizeSender(s: string | null): string | null {
  if (s === null) return null;
  const clean = Array.from(cleanText(s)).slice(0, SENDER_MAX).join('').trim();
  return clean && detectSuspicious(clean).length === 0 ? clean : null;
}

const fold = (s: string) =>
  s.normalize('NFKD').replace(/\p{M}/gu, '').toLowerCase().replace(/’/g, "'").replace(/[^\p{L}\p{N}' ]+/gu, ' ').replace(/\s+/g, ' ').trim();

/** The closed set the core lets through unverified (`ifa-voice` `CLOSED_ANSWERS`); « non » takes no action. */
const ANSWER_ACTIONS: Readonly<Record<string, 'done' | 'snooze' | 'dismiss' | null>> = {
  oui: 'done',
  "c'est fait": 'done',
  fait: 'done',
  'plus tard': 'snooze',
  'dans dix minutes': 'snooze',
  'dans 10 minutes': 'snooze',
  stop: 'dismiss',
  non: null,
};

const titleSpeakable = (t: string, unsafe: boolean) =>
  !unsafe && t.length <= SPOKEN_TITLE_MAX && detectSuspicious(t).length === 0;
const cut = (s: string, max: number) => Array.from(s).slice(0, max).join('');

/**
 * Notice and alert policy. Order: source refused or off → dropped; normal or `recap` channel → held for the recap;
 * locked or asleep → held until unlock; a quiet moment (camera, full screen, recorder, mic) → held entirely,
 * re-probed every minute; manual do-not-disturb → card without voice; else the source's channel.
 */
export class Deliverer {
  private readonly pending: Item[] = [];
  private readonly pausedBy = new Set<'sleep' | 'lock'>();
  private dndUntil: number | null;
  private auto: DndState['auto'] = null;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private chain: Promise<void> = Promise.resolve();
  private question: { reminderId: string; until: number } | null = null;
  private readonly setTimer: typeof setTimeout;
  private readonly clearTimer: typeof clearTimeout;

  constructor(private readonly deps: DelivererDeps) {
    this.setTimer = deps.setTimer ?? setTimeout;
    this.clearTimer = deps.clearTimer ?? clearTimeout;
    const until = epochMsSchema.safeParse(deps.settings.get('notify.dnd_until'));
    this.dndUntil = until.success ? until.data : null;
  }

  /** A reminder alert (from the scheduler). */
  alert(a: AlertInput): Promise<void> {
    this.pending.push({ kind: 'alert', a, queuedAt: this.deps.now() });
    return this.flush();
  }

  async notice(input: Notice): Promise<NoticeRoute> {
    const parsed = noticeSchema.safeParse(input);
    if (!parsed.success) {
      log.warn('notice rejected', { issues: parsed.error.issues.length });
      return 'dropped';
    }
    const n = parsed.data;
    const audit = (route: NoticeRoute, reason: string) =>
      appendAudit(this.deps.db, {
        actor: 'system',
        action: 'notice.routed',
        payload: { id: n.id, source: n.source, importance: n.importance, route, reason },
      });
    if (sourcePolicy(this.deps.settings, n.source) === 'refuse') return (audit('dropped', 'refused'), 'dropped');
    const channel = this.channel(n.source);
    if (channel === 'off') return (audit('dropped', 'off'), 'dropped');
    // Stored as held first: a notice waiting for a quiet moment is still in the recap if the brain stops.
    try {
      insertNotice(this.deps.db, {
        ...n,
        title: cut(n.title, 200),
        body: n.body === null ? null : cut(n.body, 500),
        routed: 'held',
        recapId: null,
      });
    } catch (e) {
      log.warn('notice not stored', { error: e instanceof Error ? e.name : 'unknown' });
      return 'dropped';
    }
    if (n.importance === 'normal' || channel === 'recap') {
      audit('held', n.importance === 'normal' ? 'normal' : 'recap_channel');
      return 'held';
    }
    return new Promise((settle) => {
      this.pending.push({ kind: 'notice', n, wantsVoice: channel === 'voice', queuedAt: this.deps.now(), settle });
      void this.flush();
    });
  }

  /** Manual do-not-disturb until `until` (null: off). Cards still show; nothing is spoken. */
  dnd(until: number | null): void {
    this.dndUntil = until !== null && until > this.deps.now() ? until : null;
    this.emitDnd();
  }

  power(state: 'launch' | 'sleep' | 'wake' | 'lock' | 'unlock'): void {
    if (state === 'sleep' || state === 'lock') {
      this.pausedBy.add(state);
      return;
    }
    if (state === 'wake') this.pausedBy.delete('sleep');
    if (state === 'unlock') this.pausedBy.delete('lock');
    void this.flush();
  }

  heldCount(): number {
    return this.pending.length;
  }

  /**
   * An unverified short answer (`voice.utterance` with `unverified`): it may only act on the reminder whose
   * question was just spoken, once. Anything else is ignored and never reaches the agent.
   */
  takeAnswer(text: string): { reminderId: string; action: 'done' | 'snooze' | 'dismiss' } | null {
    const q = this.question;
    this.question = null;
    if (!q || this.deps.now() > q.until) return null;
    const action = Object.hasOwn(ANSWER_ACTIONS, fold(text)) ? ANSWER_ACTIONS[fold(text)] : null;
    return action ? { reminderId: q.reminderId, action } : null;
  }

  /** Serialised: deliveries queued in the same tick are delivered (or held) together. */
  private flush(): Promise<void> {
    this.chain = this.chain.then(() => this.drain()).catch((e) => {
      log.error('delivery failed', { error: e instanceof Error ? e.name : 'unknown' });
    });
    return this.chain;
  }

  private async drain(): Promise<void> {
    if (this.pending.length === 0 || this.pausedBy.size > 0) return this.settleHeld();
    const probe = await this.probe();
    this.setAuto(probe.auto);
    if (probe.auto !== null) {
      this.settleHeld();
      this.arm();
      return;
    }
    this.disarm();
    this.deliver(this.pending.splice(0), probe.voiceOk);
  }

  private async probe(): Promise<Probe> {
    if (this.deps.settings.get('notify.auto_quiet') === false) return { auto: null, voiceOk: true };
    try {
      const q = await this.deps.core.request('system.quiet', {}, { timeoutMs: QUIET_PROBE_TIMEOUT_MS });
      const auto = q.cameraInUse
        ? 'camera'
        : q.recordingApp !== null
          ? 'recording'
          : q.fullscreen
            ? 'fullscreen'
            : q.micInUseByOther === true
              ? 'mic'
              : null;
      return { auto, voiceOk: true };
    } catch (e) {
      log.warn('quiet probe failed', { error: e instanceof Error ? e.name : 'unknown' });
      return { auto: null, voiceOk: false };
    }
  }

  /** Held notices answer `held` now; they are delivered later. */
  private settleHeld(): void {
    for (const it of this.pending) {
      if (it.kind === 'notice' && it.settle) {
        it.settle('held');
        it.settle = undefined;
      }
    }
  }

  private deliver(items: Item[], voiceOk: boolean): void {
    const now = this.deps.now();
    const voice = voiceOk && this.deps.voiceEnabled() && !(this.dndUntil !== null && now < this.dndUntil);
    // One card per reminder: a held reminder whose follow-up is also held rings once, as its latest alert.
    const latest = new Map<string, number>();
    items.forEach((it, i) => it.kind === 'alert' && latest.set(it.a.reminderId, i));
    const live = items.filter((it, i) => {
      if (it.kind === 'notice') return true;
      if (latest.get(it.a.reminderId) !== i) return false;
      const r = getReminder(this.deps.db, it.a.reminderId);
      return r !== null && isActive(r.state);
    });
    const late = (it: Item) => now - it.queuedAt > LATE_GRACE_MS || (it.kind === 'alert' && it.a.late);

    if (live.length > BURST_MAX) {
      this.deps.emit({
        kind: 'alert',
        alert: {
          id: `burst-${now}`,
          type: 'notice',
          title: BURST_TITLE_FR(live.length),
          body: null,
          at: now,
          late: live.some(late),
          reminderId: null,
          recapId: null,
          actions: ['open_panel', 'dismiss'],
        },
      });
      const wantsVoice = live.some((it) => (it.kind === 'notice' ? it.wantsVoice : this.alertWantsVoice(it.a)));
      if (voice && wantsVoice) this.say(BURST_SPOKEN_FR(live.length));
      for (const it of live) if (it.kind === 'notice') this.routed(it, 'bubble', 'burst');
    } else {
      for (const it of live) {
        if (it.kind === 'notice') this.deliverNotice(it, voice, late(it));
        else this.deliverAlert(it.a, voice, late(it));
      }
    }
  }

  private deliverNotice(it: Extract<Item, { kind: 'notice' }>, voice: boolean, late: boolean): void {
    const { n } = it;
    this.deps.emit({
      kind: 'alert',
      alert: {
        id: n.id,
        type: 'notice',
        title: cut(cleanText(n.title), 200),
        body: n.body === null ? null : cut(cleanText(n.body), 500),
        at: n.at,
        late,
        reminderId: null,
        recapId: null,
        actions: ['mute', 'dismiss'],
      },
    });
    const spoken = voice && it.wantsVoice;
    if (spoken) {
      const label = Object.hasOwn(SOURCE_LABELS_FR, n.source) ? SOURCE_LABELS_FR[n.source]! : n.source;
      const sender = n.speechUnsafe ? null : sanitizeSender(n.sender);
      this.say(NOTICE_SPOKEN_FR(label, sender), late);
    }
    this.routed(it, spoken ? 'voice' : 'bubble', spoken ? 'voice' : it.wantsVoice ? 'voice_unavailable' : 'bubble');
  }

  private deliverAlert(a: AlertInput, voice: boolean, late: boolean): void {
    const r = getReminder(this.deps.db, a.reminderId)!;
    const card: Alert = {
      // One card per reminder: a later alert of the same reminder replaces it.
      id: a.reminderId,
      type: a.type,
      title: cut(r.title, 200),
      body: null,
      at: a.at,
      late,
      reminderId: a.reminderId,
      recapId: null,
      actions: a.type === 'prealert' ? ['done', 'dismiss'] : ['done', 'snooze', 'dismiss'],
    };
    // The card goes first: the core ties the spoken question to it before opening the microphone.
    this.deps.emit({ kind: 'alert', alert: card });
    if (!voice || !this.alertWantsVoice(a)) return;
    const safe = a.speech === 'title' && titleSpeakable(r.title, a.speechUnsafe || r.speechUnsafe);
    const text =
      a.type === 'prealert'
        ? safe ? PREALERT_SPOKEN_FR(r.title, r.prealertMin) : REMINDER_GENERIC_FR
        : a.type === 'followup'
          ? safe ? FOLLOWUP_SPOKEN_FR(r.title) : FOLLOWUP_GENERIC_FR
          : safe ? REMINDER_SPOKEN_FR(r.title) : REMINDER_GENERIC_FR;
    const asked = this.say(text, late, a.type === 'followup');
    if (asked) this.question = { reminderId: a.reminderId, until: this.deps.now() + ANSWER_WINDOW_MS };
  }

  private alertWantsVoice(a: AlertInput): boolean {
    return a.speech !== 'none' && a.channel !== 'bubble';
  }

  /** Speaks a template; true when it was spoken as is (not replaced by the caution phrase). */
  private say(text: string, late = false, listenAfter = false): boolean {
    const s = speakTemplate(late ? `${LATE_PREFIX_FR} ${text}` : text);
    this.deps.speak(s.text, s.guarded || !listenAfter ? {} : { listenAfter: true });
    return !s.guarded && listenAfter;
  }

  private routed(it: Extract<Item, { kind: 'notice' }>, route: 'voice' | 'bubble', reason: string): void {
    const { n } = it;
    setNoticeRouted(this.deps.db, n.id, route);
    appendAudit(this.deps.db, {
      actor: 'system',
      action: 'notice.routed',
      payload: { id: n.id, source: n.source, importance: n.importance, route, reason },
    });
    it.settle?.(route);
    it.settle = undefined;
  }

  private channel(source: string): NoticeChannel {
    const raw = this.deps.settings.get('notify.sources');
    const set = z.record(z.string(), z.unknown()).safeParse(raw);
    const v = set.success && Object.hasOwn(set.data, source) ? set.data[source] : undefined;
    const parsed = z.enum(['voice', 'bubble', 'recap', 'off']).safeParse(v);
    if (parsed.success) return parsed.data;
    return Object.hasOwn(DEFAULT_NOTICE_CHANNELS, source) ? DEFAULT_NOTICE_CHANNELS[source]! : 'recap';
  }

  private setAuto(auto: DndState['auto']): void {
    if (auto === this.auto) return;
    this.auto = auto;
    this.emitDnd();
  }

  private emitDnd(): void {
    this.deps.emit({ kind: 'dnd', dnd: { until: this.dndUntil, auto: this.auto } });
  }

  private arm(): void {
    if (this.timer !== null) return;
    this.timer = this.setTimer(() => {
      this.timer = null;
      void this.flush();
    }, QUIET_REPROBE_MS);
  }

  private disarm(): void {
    if (this.timer !== null) this.clearTimer(this.timer);
    this.timer = null;
  }
}
