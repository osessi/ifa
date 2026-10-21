import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { VoicePackDownloadResult, VoicePackStatus } from '@ifa/protocol';
import fr from '../../i18n/fr.json';
import { fmt, formatBytes } from '../../i18n/format';
import { Button } from '../../ui/Button';
import { EnrollFlow } from '../../voice/EnrollFlow';
import { downloadErrorText } from './Models';
import { StepFrame, type Nav } from '../StepFrame';

const t = fr.setup.voice;
const pack_t = fr.voice.settings.pack;

/** Voice screen: the enrollment, once the voice pack is downloaded and verified. */
export function Voice({
  nav,
  onNext,
  pack,
  pct,
  packError,
  enrolled,
  onEnrolled,
  onRetry,
}: {
  nav: Nav;
  onNext: () => void;
  /** `null`: the status could not be read. */
  pack: VoicePackStatus | null;
  /** Voice pack download progress (0..1), `null` when unknown or not running. */
  pct: number | null;
  /** Error code of the last voice pack download, if it failed. */
  packError: string | null;
  enrolled: boolean;
  onEnrolled: () => void;
  /** Re-reads the voice pack status. */
  onRetry: () => void;
}) {
  const [refused, setRefused] = useState<string | null>(null);
  const ready = pack?.missingBytes === 0;
  const running = !ready && (pack?.downloading === true || pct !== null);
  const error = refused ?? packError;
  const download = () => {
    setRefused(null);
    invoke<VoicePackDownloadResult>('voice_pack_download')
      .then((r) => ('error' in r ? setRefused(r.error) : onRetry()))
      .catch(() => setRefused('other'));
  };
  return (
    <StepFrame title={t.title} body={t.body} nav={nav} onNext={onNext} nextDisabled={!enrolled} top>
      {pack === null ? (
        <p className="ui-error" role="alert">
          {t.statusFailed}{' '}
          <Button variant="plain" size="small" onClick={onRetry}>
            {fr.setup.retry}
          </Button>
        </p>
      ) : (
        !ready &&
        !running && (
          <div className="enroll-actions">
            <Button variant="secondary" onClick={download}>
              {error ? pack_t.retry : fmt(t.download, { size: formatBytes(pack.missingBytes) })}
            </Button>
            {error && (
              <span className="ui-error" role="alert">
                {fmt(pack_t.failed, { reason: downloadErrorText(error) })}
              </span>
            )}
          </div>
        )
      )}
      <EnrollFlow onDone={onEnrolled} pack={{ ready, running, pct }} />
    </StepFrame>
  );
}
