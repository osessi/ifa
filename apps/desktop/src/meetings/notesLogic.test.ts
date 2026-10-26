import { describe, expect, it } from 'vitest';
import type { MeetingLine } from '@ifa/protocol';
import { canAddAll, clock, renamable, speakerName, systemBanner, visibleLines } from './notesLogic';

const line = (speaker: string, start: number, end: number, text = 'x'): MeetingLine => ({ speaker, start, end, text });

describe('meeting notes logic', () => {
  it('ifa_duplicates_are_shown_once', () => {
    const lines = [
      line('me', 0, 2),
      // The computer's copy and the microphone's copy of the same sentence.
      line('ifa', 2.5, 5, 'Bonjour à tous'),
      line('ifa', 2.7, 5.2, 'Bonjour à tous'),
      line('p1', 5.5, 7),
      line('ifa', 8, 9, 'Plus tard'),
    ];
    expect(visibleLines(lines).map((l) => `${l.speaker}@${l.start}`)).toEqual(['me@0', 'ifa@2.5', 'p1@5.5', 'ifa@8']);
    // Overlapping lines of other speakers are all kept.
    expect(visibleLines([line('me', 0, 3), line('p1', 1, 2)])).toHaveLength(2);
  });

  it('speakers_are_named', () => {
    const speakers = [
      { id: 'me', name: null },
      { id: 'p1', name: 'Koffi' },
      { id: 'p2', name: null },
    ];
    expect(speakerName('me', speakers)).toBe('Vous');
    expect(speakerName('ifa', speakers)).toBe('Ifa');
    expect(speakerName('p1', speakers)).toBe('Koffi');
    expect(speakerName('p2', speakers)).toBe('Intervenant 2');
    expect(['me', 'ifa', 'p1', 'p12'].map(renamable)).toEqual([false, false, true, true]);
  });

  it('clock_and_banner', () => {
    expect(clock(0)).toBe('0:00');
    expect(clock(247.9)).toBe('4:07');
    expect(clock(3729)).toBe('1:02:09');
    expect(systemBanner('refused')).toBe('refused');
    expect(systemBanner('unsupported')).toBe('unsupported');
    expect(systemBanner('capturing')).toBeNull();
    expect(canAddAll([{ title: 'a', owner: null, due: null, taskId: 't1' }])).toBe(false);
    expect(canAddAll([{ title: 'a', owner: null, due: null, taskId: null }])).toBe(true);
  });
});
