import { randomUUID } from 'node:crypto';
import type { ActionEntry, Job } from '@ifa/protocol';
import { cleanText } from './repo.js';

// Running jobs and the latest actions, for the panel. Memory only: nothing here reaches the disk.

const LABEL_MAX = 120;
const SUMMARY_MAX = 200;
const FEED_MAX = 20;
/** The panel shows at most this many jobs (`panelSnapshotSchema`). */
export const JOBS_MAX = 50;

const cut = (s: string, max: number) => Array.from(cleanText(s)).slice(0, max).join('');

export interface JobHandle {
  id: string;
  update(state: Job['state']): void;
  end(): void;
}

/** A job that ended, kept (latest `JOBS_MAX`) for the recap. */
export interface FinishedJob {
  id: string;
  kind: Job['kind'];
  label: string;
  startedAt: number;
  endedAt: number;
}

export class JobRegistry {
  private readonly jobs = new Map<string, Job>();
  private readonly finished: FinishedJob[] = [];

  constructor(
    private readonly now: () => number,
    private readonly changed: () => void,
  ) {}

  start(kind: Job['kind'], label: string): JobHandle {
    const id = randomUUID();
    this.jobs.set(id, { id, kind, label: cut(label, LABEL_MAX), startedAt: this.now(), state: 'running' });
    this.changed();
    return {
      id,
      update: (state) => {
        const job = this.jobs.get(id);
        if (!job || job.state === state) return;
        job.state = state;
        this.changed();
      },
      end: () => {
        const job = this.jobs.get(id);
        if (!job) return;
        this.jobs.delete(id);
        this.finished.push({ id, kind: job.kind, label: job.label, startedAt: job.startedAt, endedAt: this.now() });
        if (this.finished.length > JOBS_MAX) this.finished.shift();
        this.changed();
      },
    };
  }

  /** Oldest first, at most `JOBS_MAX`. */
  list(): Job[] {
    return [...this.jobs.values()].slice(0, JOBS_MAX).map((j) => ({ ...j }));
  }

  /** Jobs that ended at or after `since`, oldest first. */
  finishedSince(since: number): FinishedJob[] {
    return this.finished.filter((j) => j.endedAt >= since).map((j) => ({ ...j }));
  }
}

export class ActionFeed {
  private readonly entries: ActionEntry[] = [];

  constructor(private readonly changed: () => void) {}

  record(e: ActionEntry): void {
    this.entries.push({ ...e, summary: cut(e.summary, SUMMARY_MAX) });
    if (this.entries.length > FEED_MAX) this.entries.splice(0, this.entries.length - FEED_MAX);
    this.changed();
  }

  /** Newest first. */
  latest(n = FEED_MAX): ActionEntry[] {
    return n > 0 ? this.entries.slice(-Math.min(n, FEED_MAX)).reverse() : [];
  }
}
