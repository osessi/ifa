import { randomUUID } from 'node:crypto';
import type { Db } from '../db/open.js';
import type { TaintFlags } from '../legba/untrusted.js';
import type { ChatMessage } from '../models/types.js';

/** Une conversation est reprise si son dernier échange date de moins de 10 min. */
export const HISTORY_WINDOW_MS = 10 * 60_000;
/** Messages repris au plus. */
export const HISTORY_MAX_MESSAGES = 20;

/** `schedule`: an automation the owner scheduled, run while the owner may be away. */
export type Trigger = 'text' | 'voice' | 'shortcut' | 'schedule';

/** Message enregistré : le message et les drapeaux du tour au moment où il a été écrit. */
export interface StoredMessage extends TaintFlags {
  message: ChatMessage;
  ts: number;
}

interface MessageRow {
  ts: number;
  content_json: string;
  tainted: number;
  local_only: number;
  speech_unsafe: number;
}

/** Enregistre un message et avance `last_at` de la conversation, en une transaction. */
export function appendMessage(db: Db, conversationId: string, stored: StoredMessage): void {
  db.raw.transaction(() => {
    db.raw
      .prepare(
        'INSERT INTO messages (conversation_id, ts, role, content_json, tainted, local_only, speech_unsafe) VALUES (?, ?, ?, ?, ?, ?, ?)',
      )
      .run(
        conversationId,
        stored.ts,
        stored.message.role,
        JSON.stringify(stored.message),
        stored.tainted ? 1 : 0,
        stored.localOnly ? 1 : 0,
        stored.speechUnsafe ? 1 : 0,
      );
    db.raw.prepare('UPDATE conversations SET last_at = MAX(last_at, ?) WHERE id = ?').run(stored.ts, conversationId);
  })();
}

export function createConversation(db: Db, trigger: Trigger, now: number): string {
  const id = randomUUID();
  db.raw.prepare('INSERT INTO conversations (id, started_at, last_at, trigger) VALUES (?, ?, ?, ?)').run(id, now, now, trigger);
  return id;
}

const isFresh = (lastAt: number, now: number) => now - lastAt < HISTORY_WINDOW_MS;

/**
 * Les 20 derniers messages de la conversation si son dernier échange date de moins de 10 min,
 * sinon `null`. L'historique commence par un message utilisateur, et chaque appel d'outil
 * repris a son résultat (un tour interrompu n'en laisse pas d'orphelin, que les fournisseurs
 * refuseraient).
 */
export function recentHistory(db: Db, conversationId: string, now: number): StoredMessage[] | null {
  const conv = db.raw.prepare('SELECT last_at FROM conversations WHERE id = ?').get(conversationId) as
    | { last_at: number }
    | undefined;
  if (!conv || !isFresh(conv.last_at, now)) return null;
  const rows = db.raw
    .prepare(
      'SELECT ts, content_json, tainted, local_only, speech_unsafe FROM messages WHERE conversation_id = ? ORDER BY id DESC LIMIT ?',
    )
    .all(conversationId, HISTORY_MAX_MESSAGES) as MessageRow[];
  const stored = rows.reverse().flatMap((row): StoredMessage[] => {
    try {
      return [
        {
          message: JSON.parse(row.content_json) as ChatMessage,
          ts: row.ts,
          tainted: row.tainted !== 0,
          localOnly: row.local_only !== 0,
          speechUnsafe: row.speech_unsafe !== 0,
        },
      ];
    } catch {
      return [];
    }
  });
  return sanitizeHistory(stored);
}

/**
 * Conversation du tour : celle demandée (ou, sans identifiant, la plus récente) si elle est
 * encore ouverte, avec son historique ; sinon une nouvelle conversation. An automation's turn always starts its own
 * conversation, and the owner's turns never resume one.
 */
export function openConversation(
  db: Db,
  opts: { conversationId?: string; trigger: Trigger; now: number },
): { id: string; history: StoredMessage[] } {
  if (opts.trigger === 'schedule') return { id: createConversation(db, opts.trigger, opts.now), history: [] };
  const id =
    opts.conversationId ??
    (
      db.raw.prepare("SELECT id FROM conversations WHERE trigger != 'schedule' ORDER BY last_at DESC, rowid DESC LIMIT 1").get() as
        | { id: string }
        | undefined
    )?.id;
  if (id !== undefined) {
    const history = recentHistory(db, id, opts.now);
    if (history) return { id, history };
  }
  return { id: createConversation(db, opts.trigger, opts.now), history: [] };
}

/**
 * Historique présentable à un modèle : commence au premier message utilisateur ; un appel
 * d'outil sans résultat est retiré, un résultat sans appel aussi.
 */
export function sanitizeHistory(stored: StoredMessage[]): StoredMessage[] {
  const first = stored.findIndex((s) => s.message.role === 'user');
  if (first < 0) return [];
  const items = stored.slice(first);
  const answered = new Set(items.flatMap((s) => (s.message.role === 'tool' ? [s.message.callId] : [])));
  const out: StoredMessage[] = [];
  const open = new Set<string>();
  for (const s of items) {
    const m = s.message;
    if (m.role === 'assistant' && m.toolCalls?.length) {
      const calls = m.toolCalls.filter((c) => answered.has(c.id));
      if (calls.length === 0 && !m.content) continue;
      for (const c of calls) open.add(c.id);
      out.push({ ...s, message: calls.length > 0 ? { ...m, toolCalls: calls } : { role: 'assistant', content: m.content } });
    } else if (m.role === 'tool') {
      if (!open.delete(m.callId)) continue;
      out.push(s);
    } else {
      out.push(s);
    }
  }
  return out;
}
