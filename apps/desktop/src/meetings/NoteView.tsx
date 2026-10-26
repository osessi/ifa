import { useState } from 'react';
import type { MeetingNote } from '@ifa/protocol';
import { displayText } from '../graph/text';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { Badge } from '../ui/Badge';
import { Button } from '../ui/Button';
import { Icon } from '../ui/Icon';
import { PlainText } from '../ui/PlainText';
import { canAddAll, clock, meetingDate, meetingTitle, minutes, renamable, speakerName, systemBanner, visibleLines } from './notesLogic';

const t = fr.meetings.note;
const day = new Intl.DateTimeFormat('fr-FR', { dateStyle: 'medium' });

export interface NoteActions {
  rename: (speaker: string, name: string) => Promise<void>;
  /** An action item's index, or every one not in the panel yet. */
  add: (index: number | 'all') => Promise<void>;
  copy: () => Promise<void>;
  remove: () => void;
  openSettings: () => void;
}

/** One speaker's name, renamed in place (« Intervenant 1 » → « Paul »). */
function Speaker({ id, note, rename }: { id: string; note: MeetingNote; rename: NoteActions['rename'] }) {
  const name = speakerName(id, note.speakers);
  const [draft, setDraft] = useState<string | null>(null);
  if (draft === null)
    return (
      <li className="meet-speaker">
        <PlainText value={name} max={80} />
        {renamable(id) && (
          <Button variant="plain" size="small" onClick={() => setDraft(note.speakers.find((s) => s.id === id)?.name ?? '')}>
            {t.rename}
          </Button>
        )}
      </li>
    );
  const save = () => {
    const v = draft.trim();
    if (v) void rename(id, v).then(() => setDraft(null));
  };
  return (
    <li className="meet-speaker">
      <input
        aria-label={fmt(t.renameLabel, { speaker: name })}
        value={draft}
        maxLength={80}
        autoFocus
        onChange={(e) => setDraft(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter') save();
          if (e.key === 'Escape') setDraft(null);
        }}
      />
      <Button variant="primary" size="small" disabled={!draft.trim()} onClick={save}>
        {t.save}
      </Button>
      <Button variant="plain" size="small" onClick={() => setDraft(null)}>
        {t.cancel}
      </Button>
    </li>
  );
}

/** One meeting's notes: summary, decisions, action items, then the transcript by speaker. */
export function NoteView({ note, actions }: { note: MeetingNote; actions: NoteActions }) {
  const banner = systemBanner(note.systemState);
  const speakers = note.speakers.map((s) => s.id).filter((id) => id !== 'ifa');
  return (
    <article className="meet-note">
      <header className="meet-note-head">
        <div className="grow">
          <h2>
            <PlainText value={meetingTitle(note.title, note.startedAt)} />
          </h2>
          <p className="hint">
            {meetingDate(note.startedAt)} · {fmt(fr.meetings.duration, { n: minutes(note.seconds) })}
            {note.localOnly && (
              <>
                {' '}
                <Badge tone="neutral">
                  <Icon name="lock" size={11} /> {t.localOnly}
                </Badge>
              </>
            )}
          </p>
        </div>
        <Button variant="secondary" onClick={() => void actions.copy()}>
          <Icon name="copy" size={14} /> {t.copy}
        </Button>
        <Button variant="destructive" onClick={actions.remove}>
          {t.delete}
        </Button>
      </header>

      {banner === 'refused' && (
        <div className="note note-warn" role="status">
          <p>{t.refused}</p>
          <p className="hint">{t.refusedHint}</p>
          <Button variant="secondary" size="small" onClick={actions.openSettings}>
            {t.settings}
          </Button>
        </div>
      )}
      {banner === 'unsupported' && (
        <p className="note note-warn" role="status">
          {t.unsupported}
        </p>
      )}
      {note.voices !== 'ok' && (
        <p className="note" role="status">
          {note.voices === 'corrupt' ? t.voicesCorrupt : t.voicesMissing}
        </p>
      )}

      <section aria-labelledby="meet-summary">
        <h3 id="meet-summary">{t.summary}</h3>
        {note.summary === null ? <p className="hint">{t.noSummary}</p> : <p className="meet-text"><PlainText value={note.summary} max={Infinity} multiline /></p>}
      </section>

      <section aria-labelledby="meet-decisions">
        <h3 id="meet-decisions">{t.decisions}</h3>
        {note.decisions.length === 0 ? (
          <p className="hint">{t.noDecisions}</p>
        ) : (
          <ul className="meet-bullets">
            {note.decisions.map((d, i) => (
              <li key={i}>
                <PlainText value={d} max={500} />
              </li>
            ))}
          </ul>
        )}
      </section>

      <section aria-labelledby="meet-tasks">
        <div className="meet-section-head">
          <h3 id="meet-tasks">{t.tasks}</h3>
          {canAddAll(note.tasks) && (
            <Button variant="secondary" size="small" onClick={() => void actions.add('all')}>
              {t.addAll}
            </Button>
          )}
        </div>
        {note.tasks.length === 0 ? (
          <p className="hint">{t.noTasks}</p>
        ) : (
          <ul className="list">
            {note.tasks.map((task, i) => (
              <li key={i} className="meet-task">
                <div className="grow">
                  <PlainText value={task.title} />
                  <span className="hint">
                    {task.owner && (
                      <>
                        {' '}
                        <PlainText value={fmt(t.owner, { owner: task.owner })} max={100} />
                      </>
                    )}
                    {task.due && /^\d{4}-\d{2}-\d{2}$/.test(task.due) && ` ${fmt(t.due, { date: day.format(Date.parse(`${task.due}T12:00:00`)) })}`}
                  </span>
                </div>
                {task.taskId === null ? (
                  <Button variant="secondary" size="small" aria-label={fmt(t.addLabel, { title: displayText(task.title, 200) })} onClick={() => void actions.add(i)}>
                    {t.add}
                  </Button>
                ) : (
                  <Badge tone="ok">
                    <Icon name="check" size={11} /> {t.added}
                  </Badge>
                )}
              </li>
            ))}
          </ul>
        )}
      </section>

      <section aria-labelledby="meet-transcript">
        <h3 id="meet-transcript">{t.transcript}</h3>
        <ul className="meet-speakers" aria-label={t.speakers}>
          {speakers.map((id) => (
            <Speaker key={id} id={id} note={note} rename={actions.rename} />
          ))}
        </ul>
        <ol className="meet-lines">
          {visibleLines(note.lines).map((l, i) => (
            <li key={i} className="meet-line" data-speaker={l.speaker === 'me' ? 'me' : l.speaker === 'ifa' ? 'ifa' : 'other'}>
              <span className="meet-clock">{clock(l.start)}</span>
              <span className="meet-who">
                <PlainText value={speakerName(l.speaker, note.speakers)} max={80} />
              </span>
              <span className="meet-text">
                <PlainText value={l.text} max={Infinity} />
              </span>
            </li>
          ))}
        </ol>
      </section>
    </article>
  );
}
