import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import fr from '../i18n/fr.json';
import './ask.css';

/** Dernières saisies, en mémoire seulement (jamais enregistrées). */
const HISTORY_MAX = 10;
const history: string[] = [];

function remember(text: string): void {
  const i = history.indexOf(text);
  if (i >= 0) history.splice(i, 1);
  history.unshift(text);
  history.length = Math.min(history.length, HISTORY_MAX);
}

const hide = () => void invoke('ask_hide').catch(() => undefined);

/**
 * Fenêtre de saisie ouverte par le raccourci : Entrée envoie, Échap ferme, ↑ / ↓ parcourent les
 * dix dernières saisies. Elle se referme quand elle perd le focus.
 */
export function AskInput() {
  const input = useRef<HTMLInputElement>(null);
  const [text, setText] = useState('');
  const [failed, setFailed] = useState(false);
  const [busy, setBusy] = useState(false);
  /** Position dans l'historique (-1 : saisie en cours). */
  const cursor = useRef(-1);
  const draft = useRef('');

  useEffect(() => {
    const win = getCurrentWindow();
    const off = win.onFocusChanged(({ payload: focused }) => {
      if (focused) {
        setFailed(false);
        cursor.current = -1;
        input.current?.focus();
        input.current?.select();
      } else {
        hide();
      }
    });
    input.current?.focus();
    return () => void off.then((f) => f());
  }, []);

  const send = async () => {
    const value = text.trim();
    if (!value || busy) return;
    setBusy(true);
    try {
      await invoke<string>('agent_ask', { text: value });
      remember(value);
      cursor.current = -1;
      setText('');
      setFailed(false);
      hide();
    } catch {
      setFailed(true);
    } finally {
      setBusy(false);
    }
  };

  const browse = (dir: 1 | -1) => {
    const next = Math.max(-1, Math.min(history.length - 1, cursor.current + dir));
    if (next === cursor.current) return;
    if (cursor.current === -1) draft.current = text;
    cursor.current = next;
    setText(next === -1 ? draft.current : history[next]!);
  };

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.nativeEvent.isComposing) return;
    switch (e.key) {
      case 'Enter':
        e.preventDefault();
        void send();
        break;
      case 'Escape':
        e.preventDefault();
        hide();
        break;
      case 'ArrowUp':
        e.preventDefault();
        browse(1);
        break;
      case 'ArrowDown':
        e.preventDefault();
        browse(-1);
        break;
    }
  };

  return (
    <div className="ask" data-failed={failed || undefined}>
      <span className="ask-glyph" aria-hidden="true" />
      <input
        ref={input}
        className="ask-input"
        type="text"
        aria-label={fr.ask.label}
        placeholder={fr.ask.placeholder}
        value={text}
        maxLength={4000}
        autoComplete="off"
        autoCorrect="off"
        spellCheck={false}
        onChange={(e) => {
          setText(e.target.value);
          setFailed(false);
        }}
        onKeyDown={onKeyDown}
      />
      <span className="ask-status" role="status" title={failed ? fr.ask.failed : undefined}>
        {failed && (
          <>
            <span aria-hidden="true">{fr.ask.failedMark}</span>
            <span className="visually-hidden">{fr.ask.failed}</span>
          </>
        )}
      </span>
    </div>
  );
}
