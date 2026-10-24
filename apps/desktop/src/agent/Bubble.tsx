import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import type { Risk, VoiceEvent } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import {
  CONFIRM_ARM_MS,
  HIDE_AFTER_MS,
  UNDO_WINDOW_MS,
  armingLeave,
  armingPointer,
  armingReset,
  bubbleVisible,
  confirmArmed,
  confirmReply,
  turnRunning,
  type AgentUiState,
  type ConfirmCard,
} from './agentStore';
import { useAgentUi } from './useAgentUi';
import { ScreenBubble, useInputBusy } from '../screen/ScreenBubble';
import { previewFor } from '../screen/screenStore';
import { notHeardText } from '../voice/voiceStore';
import { Badge } from '../ui/Badge';
import { Button } from '../ui/Button';
import { Icon } from '../ui/Icon';
import { PlainText } from '../ui/PlainText';
import { ProgressRing } from '../ui/ProgressRing';
import './bubble.css';

/** The colour token of a confirm card's left rule, by risk. */
export const RISK_RULE: Record<Risk, string> = {
  read: '--line',
  local_write: '--text-2',
  external: '--accent',
  irreversible: '--danger',
};

const providerLabel = (id: string): string => (fr.providers as Record<string, string>)[id] ?? id;

/** Texte du flux affiché seulement si la réponse écrite est active (`agent.reply_text`). */
function useStreamText(turnId: string | null): boolean {
  const [stream, setStream] = useState(true);
  useEffect(() => {
    if (turnId === null) return;
    let active = true;
    invoke<unknown>('settings_get', { key: 'agent.reply_text' })
      .then((v) => active && setStream(v !== false))
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, [turnId]);
  return stream;
}

function Countdown({ expiresAt }: { expiresAt: number }) {
  const [now, setNow] = useState(() => Date.now());
  // The ring empties from the moment the card was shown.
  const [total] = useState(() => Math.max(1, expiresAt - Date.now()));
  const left = Math.max(0, Math.ceil((expiresAt - now) / 1000));
  useEffect(() => {
    if (left === 0) return;
    // One tick per second, rescheduled after each render (no interval timer).
    const timer = window.setTimeout(() => setNow(Date.now()), 1000);
    return () => window.clearTimeout(timer);
  }, [now, left === 0]);
  return (
    <span className="countdown" aria-live="off">
      {left > 0 && <ProgressRing value={Math.max(0, expiresAt - now) / total} label={fr.bubble.confirm.timeLeft} size={14} />}
      {left > 0 ? fmt(fr.bubble.confirm.countdown, { seconds: left }) : fr.bubble.confirm.expired}
    </span>
  );
}

/**
 * Armement de la carte : boutons inactifs tant que `CONFIRM_ARM_MS` ne sont pas passées depuis
 * l'affichage (ou le dernier changement de taille de la carte, de la bulle ou de la fenêtre) et
 * que le pointeur n'est pas passé sur la carte depuis. Le cœur refuse de toute façon une
 * approbation trop rapide.
 */
function useArming(card: HTMLElement | null, inputBusy: boolean) {
  const [arming, setArming] = useState(() => armingReset(Date.now()));
  const [, tick] = useState(0);
  // Synthetic input may have moved the pointer over the card: a real move is needed after it.
  useEffect(() => setArming(armingReset(Date.now())), [inputBusy]);
  useEffect(() => {
    if (!card) return;
    const reset = () => setArming(armingReset(Date.now()));
    const observer = new ResizeObserver(reset);
    observer.observe(card);
    if (card.parentElement) observer.observe(card.parentElement);
    window.addEventListener('resize', reset);
    return () => {
      observer.disconnect();
      window.removeEventListener('resize', reset);
    };
  }, [card]);
  // Nouveau rendu à l'échéance du délai.
  useEffect(() => {
    const ms = arming.resetAt + CONFIRM_ARM_MS - Date.now();
    if (ms <= 0) return;
    const timer = window.setTimeout(() => tick((n) => n + 1), ms);
    return () => window.clearTimeout(timer);
  }, [arming.resetAt]);
  return {
    armed: confirmArmed(arming, Date.now()),
    handlers: {
      onPointerEnter: () => setArming((a) => armingPointer(a, Date.now())),
      onPointerMove: () => setArming((a) => armingPointer(a, Date.now())),
      onPointerLeave: () => setArming(armingLeave),
    },
  };
}

/** Enter never confirms (a stray or synthetic key press); Space and a click still do. */
export function blockEnter(e: { key: string; preventDefault: () => void }): void {
  if (e.key === 'Enter') e.preventDefault();
}

/** « Confirmer » is clickable only when armed, in time, idle, and with no synthetic input. */
export const approveEnabled = (s: { busy: boolean; expired: boolean; armed: boolean; inputBusy: boolean }): boolean =>
  !s.busy && !s.expired && s.armed && !s.inputBusy;

export function ConfirmBox({
  card,
  preview,
  inputBusy,
  onLost,
}: {
  card: ConfirmCard;
  /** Core preview made for this card (`null`: none, or made for another card). */
  preview: string | null;
  /** The core posts synthetic input: buttons stay disabled (the core refuses approvals too). */
  inputBusy: boolean;
  onLost: (requestId: string) => void;
}) {
  const [el, setEl] = useState<HTMLElement | null>(null);
  const { armed, handlers } = useArming(el, inputBusy);
  const [busy, setBusy] = useState(false);
  const [tooFast, setTooFast] = useState<'too_fast' | 'input_busy' | null>(null);
  const [expired, setExpired] = useState(() => Date.now() >= card.expiresAt);
  useEffect(() => {
    const ms = card.expiresAt - Date.now();
    if (ms <= 0) return;
    const timer = window.setTimeout(() => setExpired(true), ms);
    return () => window.clearTimeout(timer);
  }, [card.expiresAt]);

  const answer = async (approved: boolean) => {
    setBusy(true);
    setTooFast(null);
    const reply = confirmReply(
      await invoke<boolean>('agent_confirm', { requestId: card.requestId, approved }).then(
        (ok) => ({ ok: ok === true }),
        (error: unknown) => ({ error }),
      ),
    );
    // Transmise : la carte se ferme à l'événement `confirm_closed`.
    if (reply === 'sent') return;
    if (reply === 'lost') return onLost(card.requestId);
    setTooFast(reply);
    setBusy(false);
  };
  const titleId = `confirm-${card.requestId}`;
  return (
    <section
      ref={setEl}
      className="confirm"
      role="alertdialog"
      aria-labelledby={titleId}
      data-risk={card.risk}
      style={{ '--risk': `var(${RISK_RULE[card.risk]})` } as CSSProperties}
      {...handlers}
    >
      <header className="confirm-head">
        <strong id={titleId}>{fr.bubble.confirm.title}</strong>
        <Countdown expiresAt={card.expiresAt} />
      </header>
      <p className="confirm-summary">
        {/* What the owner approves: cleaned of bidi and invisible characters, never cut. */}
        <PlainText value={card.summary} max={Infinity} />
      </p>
      <SendDetails card={card} />
      {preview && <img className="confirm-preview" src={preview} alt={fr.bubble.confirm.previewAlt} />}
      <p className="confirm-meta">
        <span>{fmt(fr.bubble.confirm.risk, { risk: fr.risk[card.risk] })}</span>
        {card.risk === 'irreversible' && (
          <span className="confirm-touchid">
            <Icon name="fingerprint" size={13} />
            {fr.bubble.confirm.touchId}
          </span>
        )}
        {card.untrusted && <Badge tone="warn">{fr.bubble.confirm.untrusted}</Badge>}
      </p>
      {tooFast && <p className="note note-error">{tooFast === 'input_busy' ? fr.bubble.confirm.inputBusy : fr.bubble.confirm.tooFast}</p>}
      <div className="actions">
        <Button variant="secondary" size="small" disabled={busy || expired || !armed} onClick={() => void answer(false)}>
          {fr.bubble.confirm.refuse}
        </Button>
        <Button
          variant="primary"
          size="small"
          disabled={!approveEnabled({ busy, expired, armed, inputBusy })}
          onKeyDown={blockEnter}
          onClick={() => void answer(true)}
        >
          {fr.bubble.confirm.approve}
        </Button>
      </div>
    </section>
  );
}

/** Where a send happens, to whom, and what Ifa typed: each part in its own labelled element, through `PlainText` (never cut). */
export function SendDetails({ card }: { card: ConfirmCard }) {
  const t = fr.bubble.confirm.send;
  if (!card.place && !card.typed) return null;
  const omitted = card.typed?.omitted ?? 0;
  const message = card.typed?.message;
  const unlogged = card.typed?.unlogged === true;
  const partial =
    omitted > 0 ||
    unlogged ||
    (card.typed != null && !card.recipients) ||
    (card.typed != null && !message?.complete) ||
    (card.typed?.items.some((i) => !i.complete) ?? false);
  return (
    <div className="confirm-send">
      <dl>
        {card.place && (
          <div>
            <dt>{t.app}</dt>
            <dd><PlainText value={card.place.app} max={Infinity} /></dd>
          </div>
        )}
        {card.place?.title != null && (
          <div>
            <dt>{t.window}</dt>
            <dd><PlainText value={card.place.title} max={Infinity} /></dd>
          </div>
        )}
        {card.recipients?.map((r, i) => (
          <div key={`r${i}`}>
            <dt>{t[r.field]}</dt>
            <dd><PlainText value={r.text} max={Infinity} /></dd>
          </div>
        ))}
        {card.typed && !card.recipients && (
          <div>
            <dt>{t.recipient}</dt>
            <dd>{t.recipientUnverifiable}</dd>
          </div>
        )}
        {card.subject != null && (
          <div>
            <dt>{t.subject}</dt>
            <dd><PlainText value={card.subject} max={Infinity} /></dd>
          </div>
        )}
        {card.typed && (
          <div>
            <dt>{t.message}</dt>
            {message ? (
              <dd>
                <q><PlainText value={message.text} max={Infinity} multiline /></q>
                {!message.complete && <span className="note"> {fmt(t.cut, { chars: String(message.chars) })}</span>}
              </dd>
            ) : (
              <dd>{t.unverifiable}</dd>
            )}
          </div>
        )}
        {card.typed?.items.map((item, i) => (
          <div key={i}>
            <dt>{item.kind === 'pending' ? t.pending : t.typed}</dt>
            <dd>
              <q><PlainText value={item.text} max={Infinity} multiline /></q>
              {!item.complete && <span className="note"> {fmt(t.cut, { chars: String(item.chars) })}</span>}
            </dd>
          </div>
        ))}
      </dl>
      {omitted > 0 && <p className="note">{fmt(t.omitted, { count: String(omitted) })}</p>}
      {unlogged && <p className="note">{t.unlogged}</p>}
      {partial && <p className="note">{t.clickOnly}</p>}
      {card.voice === true && <p className="note">{t.voiceHint}</p>}
    </div>
  );
}

function UndoButton({ ui, onResult }: { ui: AgentUiState; onResult: (callId: string, ok: boolean) => void }) {
  const [busy, setBusy] = useState(false);
  if (!ui.undo) return null;
  const { callId } = ui.undo;
  return (
    <Button
      variant="secondary"
      size="small"
      disabled={busy}
      onClick={async () => {
        setBusy(true);
        const ok = await invoke<boolean>('agent_undo', { callId }).catch(() => false);
        setBusy(false);
        onResult(callId, ok);
      }}
    >
      {fr.bubble.undo.button}
    </Button>
  );
}

/**
 * Bulle près de l'orbe : réponse en flux (texte brut, jamais interprété), carte de
 * confirmation, avertissements, « Annuler » pendant 30 s après une action réversible.
 * Masquée 8 s après la fin du tour, jamais pendant une confirmation ni au survol.
 */
export function Bubble() {
  const [ui, dispatch] = useAgentUi();
  const [hover, setHover] = useState(false);

  // Transcribed voice command: sent by the core to this window only; the agent's answer follows
  // it in the same bubble.
  useEffect(() => {
    const unlisten = getCurrentWebviewWindow().listen<VoiceEvent>('voice-event', (e) => {
      if (e.payload.kind === 'utterance' && typeof e.payload.text === 'string') {
        dispatch({ kind: 'ui:heard', text: e.payload.text });
      }
      // Shown apart: never taken as the owner's command.
      if (e.payload.kind === 'unverifiedAnswer' && typeof e.payload.text === 'string') {
        dispatch({ kind: 'ui:unverified', text: e.payload.text });
      }
      if (e.payload.kind === 'notHeard') dispatch({ kind: 'ui:voice_hint', text: notHeardText(e.payload.reason) });
    });
    return () => void unlisten.then((f) => f());
  }, [dispatch]);
  const stream = useStreamText(ui.turnId);
  const content = useRef<HTMLDivElement>(null);

  const text = ui.phase === 'done' || stream ? ui.text : '';
  const shown = { ...ui, text };
  const visible = bubbleVisible(shown);
  const running = turnRunning(ui);
  const inputBusy = useInputBusy(ui.screen.input);

  // Masquage automatique.
  const armed = visible && ui.hideArmed && !hover && ui.confirm === null && ui.undo === null && ui.screen.fill === null && ui.screen.grant === null;
  useEffect(() => {
    if (!armed) return;
    const timer = window.setTimeout(() => dispatch({ kind: 'ui:dismiss' }), HIDE_AFTER_MS);
    return () => window.clearTimeout(timer);
  }, [armed, ui.turnId, ui.heard, ui.unverified, ui.voiceHint, dispatch]);

  // « Annuler » proposé 30 s.
  const undoId = ui.undo?.callId;
  useEffect(() => {
    if (!undoId) return;
    const timer = window.setTimeout(() => dispatch({ kind: 'ui:undo_expired', callId: undoId }), UNDO_WINDOW_MS);
    return () => window.clearTimeout(timer);
  }, [undoId, dispatch]);

  // La fenêtre suit la hauteur du contenu (bornée par le cœur) ; masquée sans contenu.
  useLayoutEffect(() => {
    if (!visible) {
      void invoke('bubble_hide').catch(() => undefined);
      setHover(false);
      return;
    }
    const el = content.current;
    if (!el) return;
    const report = () => void invoke('bubble_show', { height: el.scrollHeight }).catch(() => undefined);
    report();
    const observer = new ResizeObserver(report);
    observer.observe(el);
    return () => observer.disconnect();
  }, [visible]);

  // Fermer la bulle pendant une confirmation vaut refus (jamais une demande laissée ouverte).
  const close = () => {
    const card = ui.confirm;
    if (card) void invoke('agent_confirm', { requestId: card.requestId, approved: false }).catch(() => undefined);
    dispatch({ kind: 'ui:dismiss' });
  };

  if (!visible) return <div className="bubble" hidden />;

  return (
    <div
      className="bubble"
      role="region"
      aria-label={fr.bubble.label}
      onMouseEnter={() => setHover(true)}
      onMouseLeave={() => setHover(false)}
    >
      <div className="bubble-content" ref={content}>
        <header className="bubble-head">
          {ui.route?.online ? (
            <Badge tone="accent">{fmt(fr.bubble.online, { provider: providerLabel(ui.route.provider) })}</Badge>
          ) : (
            <span />
          )}
          <span className="bubble-tools">
            {running && (
              <Button variant="plain" size="small" onClick={() => void invoke('agent_cancel', { turnId: ui.turnId }).catch(() => undefined)}>
                {fr.bubble.stop}
              </Button>
            )}
            <Button variant="plain" size="small" aria-label={fr.bubble.close} title={fr.bubble.close} onClick={close}>
              <Icon name="x" size={14} />
            </Button>
          </span>
        </header>

        {ui.heard !== null && (
          <p className="bubble-heard muted">
            <PlainText value={fmt(fr.bubble.heard, { text: ui.heard })} max={Infinity} />
          </p>
        )}
        {ui.unverified !== null && (
          <p className="bubble-heard muted">
            <PlainText value={fmt(fr.bubble.unverified, { text: ui.unverified })} max={Infinity} />
          </p>
        )}

        {ui.voiceHint !== null && <p className="note">{ui.voiceHint}</p>}

        <ScreenBubble screen={ui.screen} inputBusy={inputBusy} />

        {ui.suspicious && <p className="note note-warn">{fr.bubble.suspicious}</p>}
        {ui.notices.map((n) => (
          <p key={n} className="note">
            {fr.bubble.notice[n]}
          </p>
        ))}

        {text ? (
          <p className="bubble-text">
            <PlainText value={text} max={Infinity} multiline />
          </p>
        ) : (
          (running || (ui.heard !== null && ui.turnId === null)) &&
          !ui.confirm && <p className="bubble-text muted">{fr.bubble.working}</p>
        )}

        {ui.error && (
          <p className="note note-error">
            <PlainText value={ui.error.message} max={Infinity} />
          </p>
        )}

        {ui.confirmLost && <p className="note note-error">{fr.bubble.confirm.lost}</p>}

        {ui.confirm && (
          <ConfirmBox
            key={ui.confirm.requestId}
            card={ui.confirm}
            preview={previewFor(ui.screen, ui.confirm.requestId)}
            inputBusy={inputBusy}
            onLost={(requestId) => dispatch({ kind: 'ui:confirm_lost', requestId })}
          />
        )}

        {(ui.undo || ui.undoResult) && (
          <div className="actions actions-start">
            <UndoButton ui={ui} onResult={(callId, ok) => dispatch({ kind: 'ui:undo_result', callId, ok })} />
            {ui.undoResult && <span className="muted">{fr.bubble.undo[ui.undoResult]}</span>}
          </div>
        )}
      </div>
    </div>
  );
}
