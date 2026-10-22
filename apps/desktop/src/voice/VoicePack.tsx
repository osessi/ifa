import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import {
  VOICE_PACK_DOWNLOAD_ID,
  localDownloadProgressSchema,
  type LocalDownloadProgress,
  type BrainStatus,
  type VoicePackDownloadResult,
  type VoicePackStatus,
} from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt, formatBytes } from '../i18n/format';
import { Badge } from '../ui/Badge';
import { Button } from '../ui/Button';
import { SettingRow, SettingsGroup } from '../ui/Group';
import { ProgressRing } from '../ui/ProgressRing';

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
  Object.hasOwn(fr.prefs.library.errors, code) ? (fr.prefs.library.errors as Record<string, string>)[code]! : fr.prefs.library.errors.other;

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
        // A brain that restarted mid-download never ends its progress: nothing runs, the download is offered again.
        if (!s.downloading) setProgress((p) => (p?.state === 'downloading' || p?.state === 'verifying' ? null : p));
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
    const offBrain = listen<BrainStatus>('brain-status', (e) => e.payload.kind === 'ready' && refresh());
    return () => {
      void off.then((f) => f());
      void offBrain.then((f) => f());
    };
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
  const hint =
    view.kind === 'ready'
      ? t.ready
      : view.kind === 'missing' || view.kind === 'failed'
        ? fmt(t.missing, { size: formatBytes(view.missingBytes) })
        : view.kind === 'downloading'
          ? fmt(t.progress, { pct: view.pct })
          : undefined;
  const control =
    view.kind === 'ready' ? (
      <Badge tone="ok">{fr.prefs.library.verified}</Badge>
    ) : view.kind === 'missing' || view.kind === 'failed' || view.kind === 'diskFull' ? (
      <Button variant="secondary" onClick={() => void download()}>
        {view.kind === 'missing' ? t.download : t.retry}
      </Button>
    ) : view.kind === 'downloading' ? (
      <span className="row-controls">
        <ProgressRing value={view.pct / 100} label={t.title} />
        <Button variant="secondary" onClick={() => void invoke('voice_pack_cancel').finally(refresh)}>
          {t.cancel}
        </Button>
      </span>
    ) : null;
  return (
    <SettingsGroup>
      <div aria-live="polite">
        <SettingRow id="voice.pack" label={t.title} hint={hint} control={control}>
          {unavailable && <p className="ui-error">{t.unavailable}</p>}
          {view.kind === 'failed' && <p className="ui-error">{fmt(t.failed, { reason: errorText(view.error) })}</p>}
          {view.kind === 'diskFull' && <p className="ui-error">{fmt(t.diskFull, { size: formatBytes(view.needBytes) })}</p>}
        </SettingRow>
      </div>
    </SettingsGroup>
  );
}
