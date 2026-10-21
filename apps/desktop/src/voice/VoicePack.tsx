import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import {
  VOICE_PACK_DOWNLOAD_ID,
  localDownloadProgressSchema,
  type LocalDownloadProgress,
  type VoicePackDownloadResult,
  type VoicePackStatus,
} from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt, formatBytes } from '../i18n/format';

const t = fr.voice.settings.pack;

export type PackView =
  | { kind: 'unknown' }
  | { kind: 'ready' }
  | { kind: 'missing'; missingBytes: number }
  | { kind: 'downloading'; pct: number }
  | { kind: 'failed'; error: string; missingBytes: number }
  | { kind: 'diskFull'; needBytes: number };

/** What the voice pack row shows, from the last status, progress event and download reply. */
export function packView(status: VoicePackStatus | null, progress: LocalDownloadProgress | null, refused: VoicePackDownloadResult | null): PackView {
  if (!status) return { kind: 'unknown' };
  if (refused && 'error' in refused && refused.error === 'disk_full') {
    return { kind: 'diskFull', needBytes: Math.max(0, status.missingBytes + 1024 ** 3 - (status.freeBytes ?? 0)) };
  }
  if (progress?.state === 'downloading' || progress?.state === 'verifying' || (status.downloading && progress === null)) {
    const pct = progress?.totalBytes ? Math.floor((progress.receivedBytes / progress.totalBytes) * 100) : 0;
    return { kind: 'downloading', pct };
  }
  if (status.missingBytes === 0) return { kind: 'ready' };
  if (progress?.state === 'error') return { kind: 'failed', error: progress.error ?? 'other', missingBytes: status.missingBytes };
  return { kind: 'missing', missingBytes: status.missingBytes };
}

const errorText = (code: string): string =>
  (fr.prefs.library.errors as Record<string, string>)[code] ?? fr.prefs.library.errors.other;

/**
 * Voice pack row (settings, setup): status, download on click, progress, cancel, retry. Status
 * is read on mount and when a download ends (event-driven, no polling).
 */
export function VoicePack() {
  const [status, setStatus] = useState<VoicePackStatus | null>(null);
  const [progress, setProgress] = useState<LocalDownloadProgress | null>(null);
  const [refused, setRefused] = useState<VoicePackDownloadResult | null>(null);
  const [unavailable, setUnavailable] = useState(false);

  const refresh = useCallback(() => {
    invoke<VoicePackStatus>('voice_pack_status')
      .then((s) => {
        setStatus(s);
        setUnavailable(false);
      })
      .catch(() => setUnavailable(true));
  }, []);

  useEffect(() => {
    refresh();
    const off = listen<unknown>('models-local-progress', (e) => {
      const parsed = localDownloadProgressSchema.safeParse(e.payload);
      if (!parsed.success || parsed.data.id !== VOICE_PACK_DOWNLOAD_ID) return;
      setProgress(parsed.data);
      if (parsed.data.state !== 'downloading' && parsed.data.state !== 'verifying') refresh();
    });
    return () => void off.then((f) => f());
  }, [refresh]);

  const download = async () => {
    setProgress(null);
    try {
      const r = await invoke<VoicePackDownloadResult>('voice_pack_download');
      setRefused(r);
    } catch {
      setUnavailable(true);
    }
    refresh();
  };

  const view = packView(status, progress, refused);
  return (
    <section className="group" id="voice.pack" aria-live="polite">
      <h3>{t.title}</h3>
      {unavailable && <p className="note note-error">{t.unavailable}</p>}
      {view.kind === 'ready' && (
        <p>
          <span className="tag tag-ok">{fr.prefs.library.verified}</span> {t.ready}
        </p>
      )}
      {(view.kind === 'missing' || view.kind === 'failed') && (
        <>
          <p>{fmt(t.missing, { size: formatBytes(view.missingBytes) })}</p>
          {view.kind === 'failed' && <p className="note note-error">{fmt(t.failed, { reason: errorText(view.error) })}</p>}
          <button type="button" className="btn" onClick={() => void download()}>
            {view.kind === 'failed' ? t.retry : t.download}
          </button>
        </>
      )}
      {view.kind === 'diskFull' && (
        <>
          <p className="note note-error">{fmt(t.diskFull, { size: formatBytes(view.needBytes) })}</p>
          <button type="button" className="btn" onClick={() => void download()}>
            {t.retry}
          </button>
        </>
      )}
      {view.kind === 'downloading' && (
        <p className="progress">
          <progress max={100} value={view.pct} aria-label={t.title} />
          <span className="muted">{fmt(t.progress, { pct: view.pct })}</span>{' '}
          <button type="button" className="btn" onClick={() => void invoke('voice_pack_cancel').finally(refresh)}>
            {t.cancel}
          </button>
        </p>
      )}
    </section>
  );
}
