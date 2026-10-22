import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../../i18n/fr.json';
import { fmt } from '../../i18n/format';
import { PermissionCard, relaunch } from '../../screen/PermissionsPanel';
import { requestPermission } from '../../screen/screenStore';
import type { IconName } from '../../ui/Icon';
import { ESSENTIAL, type PermissionCard as CardName, type PermissionState } from '../flow';
import { StepFrame, type Nav } from '../StepFrame';

const t = fr.setup.permissions;
const ICON: Record<CardName, IconName> = { microphone: 'mic', accessibility: 'pointer', screenRecording: 'monitor' };

/**
 * Permissions, one card at a time in order. The only path to a macOS prompt is a click on
 * « Autoriser » (the microphone was asked at « Commencer » of the enrollment); the status is
 * re-read by the window on focus.
 */
export function Permissions({
  nav,
  onNext,
  cards,
  states,
  micAsked,
  onVoice,
  onChanged,
}: {
  nav: Nav;
  onNext: () => void;
  cards: readonly CardName[];
  states: Record<CardName, PermissionState>;
  /** macOS already asked for the microphone (it is asked only at the enrollment's « Commencer »). */
  micAsked: boolean;
  /** Back to the voice step, where « Commencer » asks for the microphone. */
  onVoice: () => void;
  onChanged: () => void;
}) {
  // The first card still to grant; with everything granted (after the Screen Recording relaunch) the last one,
  // so one « Continuer » goes on and « Retour » still walks back through them.
  const [at, setAt] = useState(() => {
    const pending = cards.findIndex((c) => states[c] !== 'granted');
    return pending === -1 ? Math.max(0, cards.length - 1) : pending;
  });
  const [asked, setAsked] = useState<ReadonlySet<CardName>>(new Set());
  const card = cards[at];
  const advance = () => (at + 1 < cards.length ? setAt(at + 1) : onNext());
  if (!card) return <StepFrame title={t.title} nav={nav} onNext={onNext} />;

  const allow =
    card === 'microphone'
      ? onVoice
      : () => {
          setAsked((a) => new Set(a).add(card));
          void requestPermission(invoke, card).then(onChanged, () => undefined);
        };
  const openSettings = () =>
    void (card === 'microphone' ? invoke('voice_open_mic_settings') : invoke('screen_open_settings', { p: card })).catch(() => undefined);

  return (
    <StepFrame
      title={t.title}
      body={t.body}
      nav={{ back: at > 0 ? () => setAt(at - 1) : nav.back, skip: states[card] === 'granted' ? null : advance }}
      onNext={advance}
      nextDisabled={states[card] !== 'granted'}
    >
      <p className="ui-hint" aria-live="polite">
        {fmt(t.cardOf, { n: at + 1, total: cards.length })}
      </p>
      <PermissionCard
        key={card}
        icon={ICON[card]}
        title={t.names[card]}
        why={ESSENTIAL.includes(card) ? `${t.why[card]} ${t.essentialHint}` : t.why[card]}
        essential={ESSENTIAL.includes(card) ? t.essential : undefined}
        state={states[card]}
        asked={asked.has(card) || (card === 'microphone' && micAsked)}
        onAllow={allow}
        onOpenSettings={openSettings}
        onRelaunch={card === 'screenRecording' ? () => relaunch() : undefined}
        note={card === 'screenRecording' ? t.relaunch : card === 'microphone' && !micAsked ? t.micFirst : undefined}
      />
    </StepFrame>
  );
}
