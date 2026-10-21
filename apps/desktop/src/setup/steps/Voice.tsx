import { invoke } from '@tauri-apps/api/core';
import type { VoicePackStatus } from '@ifa/protocol';
import fr from '../../i18n/fr.json';
import { fmt, formatBytes } from '../../i18n/format';
import { Button } from '../../ui/Button';
import { EnrollFlow } from '../../voice/EnrollFlow';
import { StepFrame, type Nav } from '../StepFrame';

const t = fr.setup.voice;

/** Voice screen: the enrollment, once the voice pack is downloaded and verified. */
export function Voice({
  nav,
  onNext,
  pack,
  pct,
  enrolled,
  onEnrolled,
}: {
  nav: Nav;
  onNext: () => void;
  pack: VoicePackStatus | null;
  /** Voice pack download progress (0..1), `null` when unknown. */
  pct: number | null;
  enrolled: boolean;
  onEnrolled: () => void;
}) {
  const ready = pack?.missingBytes === 0;
  // Unticked on the models screen, or interrupted: the owner starts it here.
  const idle = pack !== null && !ready && !pack.downloading && pct === null;
  return (
    <StepFrame title={t.title} body={t.body} nav={nav} onNext={onNext} nextDisabled={!enrolled} top>
      {idle && (
        <Button variant="secondary" onClick={() => void invoke('voice_pack_download').catch(() => undefined)}>
          {fmt(t.download, { size: formatBytes(pack.missingBytes) })}
        </Button>
      )}
      <EnrollFlow onDone={onEnrolled} pack={{ ready, pct }} />
    </StepFrame>
  );
}
