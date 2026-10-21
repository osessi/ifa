import { describe, expect, it } from 'vitest';
import fr from '../i18n/fr.json';
import { INITIAL_STEP, reduceEnroll, wakeTakeText, type EnrollEvent, type Step } from './enrollSteps';

const run = (events: EnrollEvent[]): Step => events.reduce(reduceEnroll, INITIAL_STEP);

describe('enrollment steps', () => {
  it('shows the « Ifa » takes after the reading and the phrases', () => {
    const step = run([
      { kind: 'progress', speechMs: 30000, targetMs: 30000 },
      { kind: 'phrase', index: 0, total: 1, text: 'Fa, stop.' },
      { kind: 'wakeTake', index: 1, total: 5, retry: false },
    ]);
    expect(step).toEqual({ kind: 'wake', index: 1, total: 5, retry: false });
    const text = wakeTakeText({ kind: 'wake', index: 1, total: 5, retry: false });
    expect(text.say).toBe(fr.voice.enroll.wakeSay);
    expect(text.count).toBe(fr.voice.enroll.wakeOf.replace('{n}', '2').replace('{total}', '5'));
    expect(text.warn).toBeNull();
  });

  it('asks again closer to the mic, with the text of fr.json', () => {
    const step = run([{ kind: 'wakeTake', index: 0, total: 5, retry: true }]);
    expect(wakeTakeText(step as Extract<Step, { kind: 'wake' }>).warn).toBe(fr.voice.enroll.wakeRetry);
    expect(fr.voice.enroll.wakeRetry).toBe(
      'Je vous entends mal dire mon nom : recommençons, un peu plus près du micro.',
    );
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
