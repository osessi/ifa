import { describe, expect, it } from 'vitest';
import fr from '../i18n/fr.json';
import {
  INITIAL_STEP,
  WAKE_TAKES_HEARD,
  reduceEnroll,
  ringSegments,
  wakeTakeText,
  type EnrollEvent,
  type Step,
  type WakeStep,
} from './enrollSteps';

const t = fr.voice.enroll;
const run = (events: EnrollEvent[], from: Step = INITIAL_STEP): Step => events.reduce(reduceEnroll, from);
const take = (index: number, retry = false): EnrollEvent => ({ kind: 'wakeTake', index, total: 5, retry });
const heard = (index: number, ok: boolean): EnrollEvent => ({ kind: 'wakeHeard', index, heard: ok });
const wake = (s: Step): WakeStep => {
  if (s.kind !== 'wake') throw new Error(`not a wake step: ${s.kind}`);
  return s;
};

describe('enrollment steps', () => {
  it('shows the « Ifa » takes after the reading and the phrases', () => {
    const step = wake(
      run([
        { kind: 'progress', speechMs: 30000, targetMs: 30000 },
        { kind: 'phrase', index: 0, total: 1, text: 'Fa, stop.' },
        take(0),
      ]),
    );
    expect(step).toMatchObject({ index: 0, total: 5, retry: false, heard: 0, misses: 0 });
  });

  it('fills a segment for each heard take only', () => {
    const step = wake(run([take(0), heard(0, true), take(1), heard(1, false), take(2), heard(2, true)]));
    expect(step.heard).toBe(2);
    expect(step.misses).toBe(1);
    expect(ringSegments(step, false).map((s) => s.filled)).toEqual([true, true, false, false, false]);
    expect(wakeTakeText(step).count).toBe(t.wakeCount.replace('{n}', '2').replace('{total}', '5'));
  });

  it('starts the ring over for the second round', () => {
    const first = run([take(0), heard(0, false), take(4), heard(4, false)]);
    const step = wake(run([take(0, true)], first));
    expect(step).toMatchObject({ heard: 0, retry: true, done: false });
  });

  it('guides each take with a different text from fr.json', () => {
    const guides = [0, 1, 2, 3, 4].map((i) => wakeTakeText(wake(run([take(i)]))).say);
    expect(guides).toEqual(t.wakeGuides);
    expect(new Set(guides).size).toBe(5);
  });

  it('asks again closer to the mic, then ends gracefully, with the texts of fr.json', () => {
    expect(wakeTakeText(wake(run([take(0)]))).warn).toBeNull();
    expect(wakeTakeText(wake(run([take(0, true)]))).warn).toBe(t.wakeRetry);
    expect(t.wakeRetry).toBe('Je vous entends mal dire mon nom\u202f: recommençons, un peu plus près du micro.');
    const misses = [0, 1, 2, 3, 4].flatMap((i) => [take(i, true), heard(i, false)]);
    expect(wakeTakeText(wake(run(misses))).outcome).toBe(t.wakeGiveUp);
  });

  it('shows success once enough takes are heard after the fifth', () => {
    const events = [0, 1, 2, 3, 4].flatMap((i) => [take(i), heard(i, i < WAKE_TAKES_HEARD)]);
    const step = wake(run(events));
    expect(step.done).toBe(true);
    expect(wakeTakeText(step).outcome).toBe(t.wakeSuccess);
    // Before the fifth take is judged, no outcome yet.
    expect(wakeTakeText(wake(run(events.slice(0, -1)))).outcome).toBeNull();
  });

  it('follows the mic level during a take only', () => {
    expect(wake(run([take(0), { kind: 'level', level: 0.7 }])).level).toBe(0.7);
    const phrase = run([{ kind: 'phrase', index: 0, total: 1, text: 'x' }]);
    expect(run([{ kind: 'level', level: 0.7 }], phrase)).toBe(phrase);
  });

  it('remembers the outcome of the latest take for the live region', () => {
    expect(wake(run([take(0)])).last).toBeNull();
    const missed = wake(run([take(0), heard(0, false)]));
    expect(missed.last).toBe('missed');
    expect(wakeTakeText(missed).announce).toBe(t.wakeMissed);
    const ok = wake(run([take(0), heard(0, false), take(1), heard(1, true)]));
    expect(wakeTakeText(ok).announce).toBe(t.wakeHeardTake.replace('{n}', '1').replace('{total}', '5'));
    // A new round starts without an outcome.
    expect(wake(run([take(0, true)], ok)).last).toBeNull();
  });

  it('respects reduced motion: no segment animates', () => {
    const step = wake(run([take(0), heard(0, true)]));
    expect(ringSegments(step, false)[0].animate).toBe(true);
    expect(ringSegments(step, true).every((s) => !s.animate)).toBe(true);
  });

  it('keeps the existing steps', () => {
    expect(run([{ kind: 'progress', speechMs: 15000, targetMs: 30000 }])).toEqual({ kind: 'reading', progress: 0.5 });
    const phrase = run([
      { kind: 'phrase', index: 0, total: 2, text: 'x' },
      { kind: 'retry', index: 0, reason: 'tooShort' },
    ]);
    expect(phrase).toEqual({ kind: 'phrase', index: 0, total: 2, text: 'x', retry: true });
    expect(run([{ kind: 'failed', message: 'busy' }])).toEqual({ kind: 'failed', code: 'busy' });
  });
});
