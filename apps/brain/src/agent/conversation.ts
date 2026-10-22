import { randomUUID } from 'node:crypto';
import type { Trigger } from '@ifa/protocol';
import type { Db } from '../db/open.js';
import { OWNER_ABSENT_TRIGGERS } from '../legba/gate.js';
import type { TaintFlags } from '../legba/untrusted.js';
import type { ChatMessage } from '../models/types.js';

/** Stored in place of an image: screen captures never reach SQLite. */
export const IMAGE_PLACEHOLDER = '[image]';

const withoutImages = (m: ChatMessage): ChatMessage =>
  m.role === 'user' && Array.isArray(m.content)
    ? { ...m, content: m.content.map((p) => (p.type === 'image' ? { type: 'text' as const, text: IMAGE_PLACEHOLDER } : p)) }
    : m;

/** Une conversation est reprise si son dernier échange date de moins de 10 min. */
export const HISTORY_WINDOW_MS = 10 * 60_000;
/** Messages repris au plus. */
export const HISTORY_MAX_MESSAGES = 20;

/**
 * What started the turn: the owner (`text`, `voice`, `shortcut`, `tap`, `hotkey`) or not (`schedule`: an automation's
 * turn; `event`: a turn or screen session started by an event). Neither of the last two has the owner.
 */
export type { Trigger };

/** Message enregistré : le message et les drapeaux du tour au moment où il a été écrit. */
export interface StoredMessage extends TaintFlags {
  message: ChatMessage;
  ts: number;
  /** Not cleared for speech; absent: false when written, read back as stored. */
  speechUnsafe?: boolean;
}

interface MessageRow {
  ts: number;
  content_json: string;
  tainted: number;
  local_only: number;
  speech_unsafe: number;
}

/** Enregistre un message et avance `last_at` de la conversation, en une transaction ; rend l'id du message. */
export function appendMessage(db: Db, conversationId: string, stored: StoredMessage): number {
  return db.raw.transaction(() => {
    const { lastInsertRowid } = db.raw
      .prepare(
        'INSERT INTO messages (conversation_id, ts, role, content_json, tainted, local_only, speech_unsafe) VALUES (?, ?, ?, ?, ?, ?, ?)',
      )
      .run(
        conversationId,
        stored.ts,
        stored.message.role,
        JSON.stringify(withoutImages(stored.message)),
        stored.tainted ? 1 : 0,
        stored.localOnly ? 1 : 0,
        stored.speechUnsafe ? 1 : 0,
      );
    db.raw.prepare('UPDATE conversations SET last_at = MAX(last_at, ?) WHERE id = ?').run(stored.ts, conversationId);
    return Number(lastInsertRowid);
  })();
}

/** The memories auto recall put into stored message `messageId` (see `stripForgottenRecalls`). */
export function recordRecalls(db: Db, messageId: number, items: { kind: string; id: string; line: string }[]): void {
  const insert = db.raw.prepare('INSERT OR IGNORE INTO message_recalls (message_id, kind, ref_id, line) VALUES (?, ?, ?, ?)');
  db.raw.transaction(() => {
    for (const r of items) insert.run(messageId, r.kind, r.id, r.line);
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
      // A turn being forgotten (grace period) leaves the history at once.
      `SELECT ts, content_json, tainted, local_only, speech_unsafe FROM messages m WHERE conversation_id = ?
         AND NOT EXISTS (SELECT 1 FROM episodes e WHERE e.conversation_id = m.conversation_id AND e.forget_at IS NOT NULL
           AND m.id BETWEEN e.first_message_id AND e.last_message_id)
       ORDER BY id DESC LIMIT ?`,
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
const ABSENT_SQL = [...OWNER_ABSENT_TRIGGERS].map((t) => `'${t}'`).join(', ');

export function openConversation(
  db: Db,
  opts: { conversationId?: string; trigger: Trigger; now: number },
): { id: string; history: StoredMessage[] } {
  // The owner is away (a schedule or an event): a fresh conversation, never one of his, never one of another run.
  if (OWNER_ABSENT_TRIGGERS.has(opts.trigger)) return { id: createConversation(db, opts.trigger, opts.now), history: [] };
  const id =
    opts.conversationId ??
    (
      db.raw.prepare(`SELECT id FROM conversations WHERE trigger NOT IN (${ABSENT_SQL}) ORDER BY last_at DESC, rowid DESC LIMIT 1`).get() as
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
