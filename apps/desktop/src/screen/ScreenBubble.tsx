import { useEffect, useState, type FormEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { SYNTHETIC_TAIL_MS, fillReply, type FillRequest, type GrantRequest, type ScreenUiState } from './screenStore';

/** True while the core posts synthetic input, and `SYNTHETIC_TAIL_MS` after. */
export function useInputBusy(input: boolean): boolean {
  const [tail, setTail] = useState(false);
  useEffect(() => {
    if (input) return setTail(true);
    const timer = window.setTimeout(() => setTail(false), SYNTHETIC_TAIL_MS);
    return () => window.clearTimeout(timer);
  }, [input]);
  return input || tail;
}

/** Code asked by the core: typed by the owner, sent straight to the core (never the brain). */
function FillBox({ fill, inputBusy }: { fill: FillRequest; inputBusy: boolean }) {
  const [value, setValue] = useState('');
  const [busy, setBusy] = useState(false);
  const [refused, setRefused] = useState(false);
  const answer = async (v: string | null) => {
    setBusy(true);
    // The core refuses a code while it posts synthetic input (the request stays open);
    // otherwise it closes the request (`fill_closed`) whatever the outcome.
    const reply = await invoke<boolean>('screen_fill_answer', { requestId: fill.requestId, value: v }).then(
      (ok) => fillReply({ ok }),
      (error: unknown) => fillReply({ error }),
    );
    setRefused(reply === 'input_busy');
    if (reply !== 'input_busy') setValue('');
    setBusy(false);
  };
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (value && !inputBusy) void answer(value);
  };
  const where = fill.host ? fmt(fr.bubble.screen.fill.where, { app: fill.app, host: fill.host }) : fill.app;
  return (
    <form className="confirm" onSubmit={submit} aria-labelledby={`fill-${fill.requestId}`}>
      <header className="confirm-head">
        <strong id={`fill-${fill.requestId}`}>{fr.bubble.screen.fill.title}</strong>
        <span className="muted">{where}</span>
      </header>
      <p className="confirm-summary">{fill.prompt}</p>
      <input
        type="password"
        className="fill-input"
        aria-label={fr.bubble.screen.fill.label}
        autoComplete="off"
        spellCheck={false}
        value={value}
        disabled={busy}
        onChange={(e) => setValue(e.target.value)}
      />
      <p className="hint">{fr.bubble.screen.fill.hint}</p>
      {refused && <p className="note-error">{fr.bubble.screen.fill.inputBusy}</p>}
      <div className="actions">
        <button type="button" className="btn" disabled={busy} onClick={() => void answer(null)}>
          {fr.bubble.screen.fill.refuse}
        </button>
        <button type="submit" className="btn btn-primary" disabled={busy || inputBusy || value.length === 0}>
          {fr.bubble.screen.fill.send}
        </button>
      </div>
    </form>
  );
}

/**
 * Standing send grant card: the core's own text and one button; the click goes to the core,
 * which then asks Touch ID. Never answered by voice. A click the core refuses (too soon, during
 * synthetic input) keeps the card.
 */
export function GrantBox({ grant, inputBusy }: { grant: GrantRequest; inputBusy: boolean }) {
  const [busy, setBusy] = useState(false);
  const [refused, setRefused] = useState(false);
  const answer = async (approved: boolean) => {
    setBusy(true);
    const reply = await invoke<boolean>('send_grant_answer', { requestId: grant.requestId, approved }).then(
      (ok) => fillReply({ ok }),
      (error: unknown) => fillReply({ error }),
    );
    setRefused(reply === 'input_busy');
    setBusy(false);
  };
  const t = fr.bubble.screen.grant;
  return (
    <div className="confirm" role="group" aria-labelledby={`grant-${grant.requestId}`}>
      <header className="confirm-head">
        <strong id={`grant-${grant.requestId}`}>{t.title}</strong>
      </header>
      <p className="confirm-summary">{grant.text}</p>
      <p className="hint">{t.hint}</p>
      {refused && <p className="note-error">{t.inputBusy}</p>}
      <div className="actions">
        <button type="button" className="btn" disabled={busy} onClick={() => void answer(false)}>
          {t.refuse}
        </button>
        <button type="button" className="btn btn-primary" disabled={busy || inputBusy} onClick={() => void answer(true)}>
          {t.allow}
        </button>
      </div>
    </div>
  );
}

/** Screen session in the bubble: « Ifa contrôle l'écran », Stop, current step, code request. */
export function ScreenBubble({ screen, inputBusy }: { screen: ScreenUiState; inputBusy: boolean }) {
  return (
    <>
      {screen.session !== 'off' && (
        <div className="screen-session" role="status">
          <span>{fr.bubble.screen.running}</span>
          <button type="button" className="btn" onClick={() => void invoke('screen_stop').catch(() => undefined)}>
            {fr.bubble.screen.stop}
          </button>
        </div>
      )}
      {screen.session === 'running' && screen.summary && (
        <p className="bubble-text muted">
          {screen.step !== null ? fmt(fr.bubble.screen.step, { step: screen.step, summary: screen.summary }) : screen.summary}
        </p>
      )}
      {screen.session === 'paused' && <p className="note note-warn">{fr.bubble.screen.paused}</p>}
      {screen.fill && <FillBox key={screen.fill.requestId} fill={screen.fill} inputBusy={inputBusy} />}
      {screen.grant && <GrantBox key={screen.grant.requestId} grant={screen.grant} inputBusy={inputBusy} />}
    </>
  );
}
