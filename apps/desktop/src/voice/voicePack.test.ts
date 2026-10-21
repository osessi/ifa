import { describe, expect, it } from 'vitest';
import type { LocalDownloadProgress, VoicePackStatus } from '@ifa/protocol';
import { packView } from './VoicePack';

const status = (missingBytes: number, over: Partial<VoicePackStatus> = {}): VoicePackStatus => ({
  files: [],
  missingBytes,
  freeBytes: 5 * 1024 ** 3,
  downloading: false,
  ...over,
});
const progress = (p: Partial<LocalDownloadProgress>): LocalDownloadProgress => ({
  id: 'voice_pack',
  state: 'downloading',
  receivedBytes: 0,
  totalBytes: 200,
  ...p,
});

describe('voice pack row', () => {
  it('shows_missing_ready_progress_and_failure', () => {
    expect(packView(null, null, null)).toEqual({ kind: 'unknown' });
    expect(packView(status(200), null, null)).toEqual({ kind: 'missing', missingBytes: 200 });
    expect(packView(status(0), null, null)).toEqual({ kind: 'ready' });
    expect(packView(status(200), progress({ receivedBytes: 50 }), null)).toEqual({ kind: 'downloading', pct: 25 });
    expect(packView(status(200, { downloading: true }), null, null)).toEqual({ kind: 'downloading', pct: 0 });
    expect(packView(status(200), progress({ state: 'error', error: 'hash_mismatch' }), null)).toEqual({
      kind: 'failed',
      error: 'hash_mismatch',
      missingBytes: 200,
    });
    expect(packView(status(0), progress({ state: 'done', receivedBytes: 200 }), null)).toEqual({ kind: 'ready' });
  });

  it('disk_full_tells_how_much_to_free', () => {
    const s = status(2 * 1024 ** 3, { freeBytes: 2 * 1024 ** 3 });
    expect(packView(s, null, { error: 'disk_full' })).toEqual({ kind: 'diskFull', needBytes: 1024 ** 3 });
  });
});
