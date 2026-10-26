import { calendarChoices } from '../daily/recap/calendar.js';
import { sourcePolicy } from '../legba/sources.js';
import { log } from '../log.js';
import type { RpcServer } from '../rpc/server.js';
import type { SettingsReader } from '../tools/types.js';

// At the start of a calendar event with a video link, the core may propose to record it (`meeting.propose`): the
// band's card, never a start. The macOS calendar is read ahead (never asking for access), kept in memory only.

const HOUR = 3_600_000;
const AHEAD_MS = 24 * HOUR;
/** Read again this often (and at each brain start). */
export const REFRESH_MS = 3 * HOUR;
/** A start missed by less than this (the Mac was asleep) still proposes. */
const LATE_MS = 5 * 60_000;
const VIDEO_LINK = /\b(?:[\w-]+\.)*(?:zoom\.us|meet\.google\.com|teams\.microsoft\.com|teams\.live\.com|webex\.com|facetime\.apple\.com)\b/i;

/** The event is a video meeting (its location holds a meeting service's link). */
export const hasVideoLink = (location: string | null) => location !== null && VIDEO_LINK.test(location);

export class MeetingCalendar {
  private starts: number[] = [];
  private readonly proposed = new Set<number>();
  private timer: NodeJS.Timeout | null = null;
  private refreshTimer: NodeJS.Timeout | null = null;

  constructor(
    private readonly deps: {
      server: Pick<RpcServer, 'request' | 'notify'>;
      settings: SettingsReader;
      now: () => number;
    },
  ) {}

  /** Allowed: the native calendar chosen, its policy not `refuse`, and the `meetings` source not refused. */
  private allowed(): boolean {
    try {
      return (
        calendarChoices(this.deps.settings).has('macos') &&
        sourcePolicy(this.deps.settings, 'calendar') !== 'refuse' &&
        sourcePolicy(this.deps.settings, 'meetings') !== 'refuse'
      );
    } catch {
      // The database closed under a timer (shutdown): nothing is proposed, nothing throws.
      return false;
    }
  }

  start(): void {
    void this.refresh();
  }

  stop(): void {
    if (this.timer) clearTimeout(this.timer);
    if (this.refreshTimer) clearTimeout(this.refreshTimer);
    this.timer = this.refreshTimer = null;
  }

  /** Reads the next 24 h; never asks for access (`calendar.status` must already be granted). */
  async refresh(): Promise<void> {
    if (this.refreshTimer) clearTimeout(this.refreshTimer);
    this.refreshTimer = setTimeout(() => void this.refresh(), REFRESH_MS);
    this.refreshTimer.unref?.();
    const now = this.deps.now();
    this.starts = [];
    if (this.allowed()) {
      try {
        if ((await this.deps.server.request('calendar.status', {})).status === 'granted') {
          const { events } = await this.deps.server.request('calendar.events', {
            from: now - LATE_MS,
            to: now + AHEAD_MS,
            limit: 100,
          });
          this.starts = events.filter((e) => !e.allDay && hasVideoLink(e.location)).map((e) => e.start);
        }
      } catch (e) {
        log.warn('calendar not read for meetings', {
          error: e instanceof Error ? e.name : 'unknown',
        });
      }
    }
    this.arm();
  }

  /** The next start to wait for (one timer). */
  private arm(): void {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    const now = this.deps.now();
    const next = this.starts.filter((s) => !this.proposed.has(s) && s > now - LATE_MS).sort((a, b) => a - b)[0];
    if (next === undefined) return;
    this.timer = setTimeout(() => this.fire(), Math.max(0, next - now));
    this.timer.unref?.();
  }

  /** Proposes for every start now due; never more than once per start. */
  fire(): void {
    const now = this.deps.now();
    const due = this.starts.filter((s) => !this.proposed.has(s) && s <= now && s > now - LATE_MS);
    for (const s of due) this.proposed.add(s);
    if (due.length > 0 && this.allowed()) this.deps.server.notify('meeting.propose', {});
    this.arm();
  }
}
