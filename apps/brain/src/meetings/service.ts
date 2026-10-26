import {
  MEETING_LINE_CHARS,
  MEETING_TEXT_MAX,
  SPEAKER_NAME_MAX,
  type ActionEntry,
  type MeetingLine,
  type MeetingNote,
  type MeetingReady,
  type MeetingTask,
} from '@ifa/protocol';
import { appendAudit } from '../audit/log.js';
import { cleanText } from '../daily/repo.js';
import type { Db } from '../db/open.js';
import { sourcePolicy } from '../legba/sources.js';
import { log } from '../log.js';
import { readMemorySettings } from '../memory/settings.js';
import { MemoryStore } from '../memory/store.js';
import type { SettingsReader } from '../tools/types.js';
import { MEETINGS_FR } from './prompts.fr.js';
import { summarize, type SummaryDeps } from './summary.js';

// Meeting notes: the core's transcript by speaker, stored in the encrypted database first (the core deletes the
// audio once `meeting.ready` answers), then summarised, the owner's action items added to the panel's tasks and
// the transcript kept in memory as tainted `meeting` episodes, as the `meetings` source's policy allows:
// `online` any model, `local` an on-device model only (and local-only episodes), `refuse` the note alone.
// Forgetting memory forgets the episodes, never the note: the transcript leaves only with « Mes réunions › Supprimer ».

/** The content source of every meeting, for its online / local / refuse policy (Confidentialité). */
export const MEETINGS_SOURCE = 'meetings';
/** Transcript characters per memory episode (the store keeps at most 16 000). */
export const EPISODE_CHARS = 15_000;

export interface MeetingDeps extends Omit<SummaryDeps, 'signal'> {
  settings: SettingsReader;
  timeZone?: string;
  /** Tells the memory worker there are new episodes to index. */
  kick: () => void;
  /** The panel's task (`DailyService.addTask`), on the owner's click only. */
  addTask: (t: { title: string; notes: string; dueAt?: number; createdBy: 'user'; speechUnsafe: true }) => { id: string };
  /** Forgets memory episodes (`MemoryService.forget`, as the owner). */
  forget: (episodeIds: string[]) => void;
  /** The panel's « actions » feed. */
  feed?: (e: ActionEntry) => void;
}

interface MeetingRow {
  id: string;
  title: string | null;
  app: string | null;
  startedAt: number;
  seconds: number;
  systemState: MeetingNote['systemState'];
  voices: MeetingNote['voices'];
  speakersJson: string;
  namesJson: string;
  linesJson: string;
  gapsJson: string;
  summary: string | null;
  decisionsJson: string;
  tasksJson: string;
  localOnly: number;
  notesState: 'pending' | 'done';
}

const COLUMNS = `id, title, app, started_at AS startedAt, seconds, system_state AS systemState, voices, speakers_json AS speakersJson,
  names_json AS namesJson, lines_json AS linesJson, gaps_json AS gapsJson, summary, decisions_json AS decisionsJson,
  tasks_json AS tasksJson, local_only AS localOnly, notes_state AS notesState`;

function row(db: Db, id: string): MeetingRow | null {
  return (db.raw.prepare(`SELECT ${COLUMNS} FROM meetings WHERE id = ?`).get(id) as MeetingRow | undefined) ?? null;
}

/** Plain, bounded lines: control and bidi characters gone, each at most 2000 characters, all at most 200 000. */
export function boundLines(lines: readonly MeetingLine[]): MeetingLine[] {
  const out: MeetingLine[] = [];
  let total = 0;
  for (const l of lines) {
    const text = Array.from(cleanText(l.text)).slice(0, MEETING_LINE_CHARS).join('');
    if (!text) continue;
    if (total + text.length > MEETING_TEXT_MAX) break;
    total += text.length;
    out.push({ ...l, text });
  }
  return out;
}

/** The name shown for a speaker: « Vous », « Ifa », the owner's name for it, else « Intervenant N ». */
export function speakerName(id: string, names: Record<string, string>): string {
  if (id === 'me') return MEETINGS_FR.me;
  if (id === 'ifa') return MEETINGS_FR.ifa;
  return names[id] ?? MEETINGS_FR.speaker(Number(id.slice(1)) || 0);
}

const clock = (s: number) => {
  const t = Math.max(0, Math.floor(s));
  const h = Math.floor(t / 3600);
  const mm = String(Math.floor((t % 3600) / 60)).padStart(h ? 2 : 1, '0');
  const ss = String(t % 60).padStart(2, '0');
  return h ? `${h}:${mm}:${ss}` : `${mm}:${ss}`;
};

/** « Nom : texte » lines, Ifa's own left out (never part of the notes). */
function transcriptText(lines: MeetingLine[], names: Record<string, string>, withClock: boolean): string[] {
  return transcriptLines(lines, names, withClock).map((l) => l.text);
}

function transcriptLines(lines: MeetingLine[], names: Record<string, string>, withClock: boolean): { at: number; text: string }[] {
  return lines.flatMap((l, at) =>
    l.speaker === 'ifa' ? [] : [{ at, text: `${withClock ? `[${clock(l.start)}] ` : ''}${speakerName(l.speaker, names)} : ${l.text}` }],
  );
}

const dateFr = (ms: number, timeZone?: string) =>
  new Intl.DateTimeFormat('fr-FR', {
    weekday: 'long',
    day: 'numeric',
    month: 'long',
    year: 'numeric',
    ...(timeZone ? { timeZone } : {}),
  }).format(ms);

/**
 * Memory episodes of the transcript, in parts of at most `EPISODE_CHARS`; linked to the meeting with the lines
 * each holds. `keep`: only these transcript lines (a rename leaves the forgotten parts out).
 */
function storeEpisodes(m: MeetingRow, deps: MeetingDeps, keep: (line: number) => boolean = () => true): number {
  // The policy now, not the one at recording time: refused or memory off stores nothing; the stricter flag wins.
  const policy = sourcePolicy(deps.settings, MEETINGS_SOURCE);
  if (policy === 'refuse' || !readMemorySettings(deps.settings).enabled) return 0;
  if (policy !== 'online' && m.localOnly !== 1) {
    deps.db.raw.prepare('UPDATE meetings SET local_only = 1 WHERE id = ?').run(m.id);
    m = { ...m, localOnly: 1 };
  }
  const names = JSON.parse(m.namesJson) as Record<string, string>;
  const lines: MeetingLine[] = JSON.parse(m.linesJson);
  const speakers = (JSON.parse(m.speakersJson) as string[]).filter((s) => s !== 'ifa').map((s) => speakerName(s, names));
  const title = m.title ?? MEETINGS_FR.untitled;
  const date = dateFr(m.startedAt, deps.timeZone);
  const head = MEETINGS_FR.episodeHead(title, date, Math.round(m.seconds / 60), speakers.join(', '));
  const kept = transcriptLines(lines, names, true).filter((l) => keep(l.at));
  if (kept.length === 0) return 0;
  const parts: { at: number; text: string }[][] = [[]];
  let size = 0;
  for (const line of kept) {
    if (size + line.text.length + 1 > EPISODE_CHARS - head.length - 40 && parts.at(-1)!.length > 0) {
      parts.push([]);
      size = 0;
    }
    parts.at(-1)!.push(line);
    size += line.text.length + 1;
  }
  const store = new MemoryStore(deps.db, deps.now);
  const link = deps.db.raw.prepare('INSERT INTO meeting_episodes (meeting_id, episode_id, line_from, line_to) VALUES (?, ?, ?, ?)');
  deps.db.raw.transaction(() => {
    parts.forEach((p, i) => {
      const suffix = parts.length > 1 ? MEETINGS_FR.part(i + 1, parts.length) : '';
      const episodeId = store.createEpisode({
        ts: m.startedAt,
        endedAt: m.startedAt + Math.round(m.seconds * 1000),
        source: 'meeting',
        title: MEETINGS_FR.episodeTitle(title, date) + suffix,
        content: `${head}${suffix}\n${p.map((l) => l.text).join('\n')}`,
        importance: 0.6,
        localOnly: m.localOnly === 1,
        // Others' words: never an instruction, never read aloud.
        tainted: true,
        extraction: 'pending',
      });
      link.run(m.id, episodeId, p[0]!.at, p.at(-1)!.at + 1);
    });
  })();
  deps.kick();
  return parts.length;
}

function episodeIds(db: Db, id: string): string[] {
  return (db.raw.prepare('SELECT episode_id AS e FROM meeting_episodes WHERE meeting_id = ?').all(id) as { e: string }[]).map((r) => r.e);
}

/**
 * Summary, decisions and the proposed action items. None becomes a task here: the transcript holds others' words
 * (« Vous devez… »), so a task needs the owner's click (`addMeetingTasks`).
 */
async function finishNotes(id: string, deps: MeetingDeps): Promise<void> {
  const m = row(deps.db, id);
  if (!m) return;
  // Cleared once the attempt ran to its end (a summary or none); a brain stopped meanwhile leaves it to `resumeMeetingNotes`.
  const settle = () => void deps.db.raw.prepare("UPDATE meetings SET notes_state = 'done' WHERE id = ?").run(id);
  const policy = sourcePolicy(deps.settings, MEETINGS_SOURCE);
  if (policy === 'refuse') return settle();
  const lines: MeetingLine[] = JSON.parse(m.linesJson);
  const localOnly = m.localOnly === 1 || policy !== 'online';
  const answer = await summarize(transcriptText(lines, JSON.parse(m.namesJson), false).join('\n'), localOnly, id, deps);
  if (!answer || !row(deps.db, id)) return settle();
  const title = m.title ?? MEETINGS_FR.untitled;
  const tasks: MeetingTask[] = answer.tasks
    .map((t) => ({
      title: Array.from(cleanText(t.title)).slice(0, 200).join(''),
      owner: t.owner ? Array.from(cleanText(t.owner)).slice(0, SPEAKER_NAME_MAX).join('') || null : null,
      due: t.due ?? null,
      taskId: null,
    }))
    .filter((t) => t.title);
  deps.db.raw
    .prepare("UPDATE meetings SET summary = ?, decisions_json = ?, tasks_json = ?, notes_state = 'done' WHERE id = ?")
    .run(cleanText(answer.summary), JSON.stringify(answer.decisions.map(cleanText)), JSON.stringify(tasks), id);
  const n = tasks.length;
  deps.feed?.({
    at: deps.now(),
    tool: 'meeting_notes',
    summary: `${title} : ${n} tâche${n > 1 ? 's' : ''} proposée${n > 1 ? 's' : ''}`,
    status: 'ok',
  });
}

/**
 * The owner's click on a proposed action item (`index`) or « Tout ajouter » (`'all'`): each becomes a panel task once.
 * One item that fails is skipped, the others are added. Returns how many were added.
 */
export function addMeetingTasks(id: string, which: number | 'all', deps: MeetingDeps): number {
  const m = row(deps.db, id);
  if (!m) return 0;
  const tasks: MeetingTask[] = JSON.parse(m.tasksJson);
  const picked = which === 'all' ? tasks.map((_, i) => i) : [which];
  let added = 0;
  for (const i of picked) {
    const t = tasks[i];
    if (!t || t.taskId) continue;
    const dueAt = t.due ? Date.parse(`${t.due}T09:00:00`) : NaN;
    try {
      t.taskId = deps.addTask({
        title: cleanText(t.title),
        notes: `${m.title ?? MEETINGS_FR.untitled} — ${dateFr(m.startedAt, deps.timeZone)}`,
        ...(Number.isFinite(dueAt) ? { dueAt } : {}),
        createdBy: 'user',
        speechUnsafe: true,
      }).id;
      added++;
    } catch (e) {
      log.warn('meeting task not added:', e instanceof Error ? e.name : 'error');
    }
  }
  deps.db.raw.prepare('UPDATE meetings SET tasks_json = ? WHERE id = ?').run(JSON.stringify(tasks), id);
  return added;
}

/**
 * `meeting.ready`: the note is stored (and its episodes) before this answers; summary and tasks follow in `done`.
 * The same meeting sent again (the core retrying after a crash) is not stored twice.
 */
export function ingestMeeting(p: MeetingReady, deps: MeetingDeps): { id: string; done: Promise<void> } {
  const known = row(deps.db, p.id);
  if (known) return { id: p.id, done: known.notesState === 'pending' ? notes(p.id, deps) : Promise.resolve() };
  const policy = sourcePolicy(deps.settings, MEETINGS_SOURCE);
  const lines = boundLines(p.lines);
  const title = p.title ? cleanText(p.title).slice(0, 200) || null : null;
  // The note and its episodes together: a failure stores neither, so the core's retry stores both.
  deps.db.raw.transaction(() => {
    deps.db.raw
      .prepare(
        `INSERT INTO meetings (id, title, app, started_at, seconds, system_state, voices, speakers_json, lines_json, gaps_json, local_only, created_at, notes_state)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending')`,
      )
      .run(
        p.id,
        title,
        p.app,
        p.startedAt,
        p.seconds,
        p.systemState,
        p.voices,
        JSON.stringify(p.speakers),
        JSON.stringify(lines),
        JSON.stringify(p.gaps),
        +(policy !== 'online'),
        deps.now(),
      );
    appendAudit(deps.db, {
      actor: 'user',
      action: 'meeting.stored',
      payload: {
        id: p.id,
        seconds: Math.round(p.seconds),
        lines: lines.length,
        speakers: p.speakers.length,
        systemState: p.systemState,
        voices: p.voices,
      },
    });
    storeEpisodes(row(deps.db, p.id)!, deps);
  })();
  return { id: p.id, done: notes(p.id, deps) };
}

/** Summaries in flight per database, so a resume or a retry never runs one twice. */
const inFlight = new WeakMap<Db, Map<string, Promise<void>>>();

function notes(id: string, deps: MeetingDeps): Promise<void> {
  let running = inFlight.get(deps.db);
  if (!running) inFlight.set(deps.db, (running = new Map()));
  const busy = running.get(id);
  if (busy) return busy;
  const done = finishNotes(id, deps)
    .catch((e) => log.warn('meeting notes not finished:', e instanceof Error ? e.name : 'error'))
    .finally(() => running.delete(id));
  running.set(id, done);
  return done;
}

/** At brain start: the summaries a stopped brain left unfinished (the audio is gone, the transcript is not). */
export async function resumeMeetingNotes(deps: MeetingDeps): Promise<void> {
  // The brain stopped (or a test closed the database) before this background start ran.
  if (!deps.db.raw.open) return;
  const pending = deps.db.raw.prepare("SELECT id FROM meetings WHERE notes_state = 'pending' ORDER BY started_at").all() as { id: string }[];
  // One at a time: a local model summarises one meeting at once.
  for (const { id } of pending) await notes(id, deps);
}

/** « p1 » is « Paul »: the note says so, and the memory episodes are written again with the name. */
export function renameSpeaker(id: string, speaker: string, name: string, deps: MeetingDeps): boolean {
  const m = row(deps.db, id);
  const clean = Array.from(cleanText(name)).slice(0, SPEAKER_NAME_MAX).join('');
  if (!m || !clean || speaker === 'me' || speaker === 'ifa' || !(JSON.parse(m.speakersJson) as string[]).includes(speaker)) return false;
  const names = {
    ...(JSON.parse(m.namesJson) as Record<string, string>),
    [speaker]: clean,
  };
  deps.db.raw.prepare('UPDATE meetings SET names_json = ? WHERE id = ?').run(JSON.stringify(names), id);
  // Only the parts still remembered: a part the owner forgot (its link gone, or going) is never written again. A part
  // stored before its lines were recorded (-1) keeps its episode as it is: rewriting it could bring a forgotten part back.
  const live = deps.db.raw
    .prepare(
      `SELECT l.episode_id AS e, l.line_from AS lineFrom, l.line_to AS lineTo FROM meeting_episodes l JOIN episodes e ON e.id = l.episode_id
       WHERE l.meeting_id = ? AND e.forget_at IS NULL AND l.line_from >= 0`,
    )
    .all(id) as { e: string; lineFrom: number; lineTo: number }[];
  if (live.length > 0) {
    const drop = deps.db.raw.prepare('DELETE FROM meeting_episodes WHERE meeting_id = ? AND episode_id = ?');
    for (const l of live) drop.run(id, l.e);
    deps.forget(live.map((l) => l.e));
    storeEpisodes(row(deps.db, id)!, deps, (at) => live.some((l) => at >= l.lineFrom && at < l.lineTo));
  }
  return true;
}

/** Deletes the note and forgets its episodes; tasks already in the panel stay the owner's. */
export function deleteMeeting(id: string, deps: MeetingDeps): boolean {
  if (!row(deps.db, id)) return false;
  const old = episodeIds(deps.db, id);
  deps.db.raw.prepare('DELETE FROM meetings WHERE id = ?').run(id);
  if (old.length > 0) deps.forget(old);
  appendAudit(deps.db, {
    actor: 'user',
    action: 'meeting.deleted',
    payload: { id },
  });
  return true;
}

export function getMeeting(db: Db, id: string): MeetingNote | null {
  const m = row(db, id);
  if (!m) return null;
  const names = JSON.parse(m.namesJson) as Record<string, string>;
  return {
    id: m.id,
    title: m.title,
    app: m.app,
    startedAt: m.startedAt,
    seconds: m.seconds,
    systemState: m.systemState,
    voices: m.voices,
    speakers: (JSON.parse(m.speakersJson) as string[]).map((s) => ({
      id: s as MeetingNote['speakers'][number]['id'],
      name: names[s] ?? null,
    })),
    lines: JSON.parse(m.linesJson),
    gaps: JSON.parse(m.gapsJson),
    summary: m.summary,
    decisions: JSON.parse(m.decisionsJson),
    tasks: JSON.parse(m.tasksJson),
    localOnly: m.localOnly === 1,
  };
}

export function listMeetings(
  db: Db,
  limit = 50,
): {
  id: string;
  title: string | null;
  startedAt: number;
  seconds: number;
  tasks: number;
}[] {
  const rows = db.raw
    .prepare('SELECT id, title, started_at AS startedAt, seconds, tasks_json AS t FROM meetings ORDER BY started_at DESC LIMIT ?')
    .all(limit) as {
    id: string;
    title: string | null;
    startedAt: number;
    seconds: number;
    t: string;
  }[];
  return rows.map(({ t, ...r }) => ({
    ...r,
    tasks: (JSON.parse(t) as unknown[]).length,
  }));
}

/** The note as Markdown (« Copier en Markdown »). */
export function meetingMarkdown(db: Db, id: string, timeZone?: string): string | null {
  const m = getMeeting(db, id);
  if (!m) return null;
  const names = Object.fromEntries(m.speakers.filter((s) => s.name).map((s) => [s.id, s.name!]));
  const out = [`# ${m.title ?? MEETINGS_FR.untitled}`, '', `_${dateFr(m.startedAt, timeZone)} · ${Math.round(m.seconds / 60)} min_`, ''];
  out.push(`## ${MEETINGS_FR.mdSummary}`, '', m.summary ?? MEETINGS_FR.mdNoSummary, '');
  if (m.decisions.length) out.push(`## ${MEETINGS_FR.mdDecisions}`, '', ...m.decisions.map((d) => `- ${d}`), '');
  if (m.tasks.length)
    out.push(
      `## ${MEETINGS_FR.mdTasks}`,
      '',
      ...m.tasks.map((t) => `- [ ] ${t.title}${t.owner ? ` (${t.owner})` : ''}${t.due ? ` — ${t.due}` : ''}`),
      '',
    );
  out.push(`## ${MEETINGS_FR.mdTranscript}`, '');
  for (const l of m.lines.filter((x) => x.speaker !== 'ifa')) out.push(`**${speakerName(l.speaker, names)}** (${clock(l.start)}) : ${l.text}`, '');
  return out.join('\n');
}
