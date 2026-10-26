import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
import type { MeetingNote } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { createRelockTimer } from '../memory/memoryLogic';
import { Button } from '../ui/Button';
import { ConfirmDialog } from '../ui/ConfirmDialog';
import { Icon } from '../ui/Icon';
import { PlainText } from '../ui/PlainText';
import { NoteView } from './NoteView';
import { meetingDate, meetingTitle, minutes } from './notesLogic';
import './meetings.css';

const t = fr.meetings;
/** The core's idle relock (`UNLOCK_WINDOW` in memory_cmd.rs): the notes share the memory's lock. */
const UNLOCK_WINDOW_MS = 5 * 60_000;

interface Summary {
  id: string;
  title: string | null;
  startedAt: number;
  seconds: number;
  tasks: number;
}
/** A meeting cut short by a crash or failed too often (`meetings_waiting`). */
interface Waiting {
  id: string;
  startedAt: number;
  seconds: number;
  failed: boolean;
}
interface Confirm {
  title: string;
  body: string;
  run: () => Promise<void>;
}

class Locked extends Error {}

let relockTimer: { touch: () => void } | null = null;

/** A command through the core's gate; a locked view (or a refused prompt) throws `Locked`. */
async function call<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  try {
    const r = await invoke<T>(cmd, args);
    relockTimer?.touch();
    return r;
  } catch (e) {
    if (e === 'locked' || e === 'refused') throw new Locked();
    throw e;
  }
}

function LockedScreen({ onUnlock }: { onUnlock: () => void }) {
  const [refused, setRefused] = useState(false);
  return (
    <div className="mem-locked">
      <h2>{t.locked.title}</h2>
      <p className="hint">{t.locked.hint}</p>
      <Button
        variant="primary"
        onClick={() =>
          void invoke('meetings_open')
            .then(onUnlock)
            .catch(() => setRefused(true))
        }
      >
        {t.locked.unlock}
      </Button>
      {refused && <p className="note-error">{t.locked.refused}</p>}
    </div>
  );
}

/** The meetings window (« Mes réunions » in the panel, after the memory's unlock). */
export function MeetingsView() {
  const [locked, setLocked] = useState(false);
  const [items, setItems] = useState<Summary[] | null>(null);
  const [waiting, setWaiting] = useState<Waiting[]>([]);
  const [open, setOpen] = useState<MeetingNote | null>(null);
  const [confirm, setConfirm] = useState<Confirm | null>(null);
  const [notice, setNotice] = useState<{ text: string; error: boolean } | null>(null);

  const relock = useCallback(() => {
    setLocked(true);
    setItems(null);
    setWaiting([]);
    setOpen(null);
    setConfirm(null);
    setNotice(null);
  }, []);
  const fail = useCallback(
    (e: unknown, text: string = t.note.failed) => {
      if (e instanceof Locked) relock();
      else setNotice({ text, error: true });
    },
    [relock],
  );

  const load = useCallback(async () => {
    try {
      const [list, w] = await Promise.all([call<{ items: Summary[] }>('meetings_list', { params: {} }), call<Waiting[]>('meetings_waiting')]);
      setItems(list.items);
      setWaiting(w);
    } catch (e) {
      fail(e, t.loadFailed);
    }
  }, [fail]);

  const show = useCallback(
    async (id: string) => {
      try {
        const r = await call<{ meeting: MeetingNote | null }>('meetings_get', { params: { id } });
        setOpen(r.meeting);
        setNotice(null);
      } catch (e) {
        fail(e, t.loadFailed);
      }
    },
    [fail],
  );

  useEffect(() => {
    const timer = createRelockTimer(UNLOCK_WINDOW_MS, relock);
    relockTimer = timer;
    timer.touch();
    const w = getCurrentWebviewWindow();
    const un = w.listen('memory-locked', relock);
    // Shown again: a meeting may have been processed meanwhile.
    const focus = w.onFocusChanged(({ payload }) => payload && void load());
    void load();
    return () => {
      timer.stop();
      relockTimer = null;
      void un.then((f) => f());
      void focus.then((f) => f());
    };
  }, [relock, load]);

  if (locked)
    return (
      <div className="memory">
        <LockedScreen
          onUnlock={() => {
            relockTimer?.touch();
            setLocked(false);
            void load();
          }}
        />
      </div>
    );

  const note = open;
  const act = async (run: () => Promise<unknown>) => {
    try {
      await run();
      if (note) await show(note.id);
    } catch (e) {
      fail(e);
    }
  };

  return (
    <>
      <div className="memory meetings" inert={!!confirm}>
        {notice && (
          <p className={`note ${notice.error ? 'note-error' : ''}`} role="status">
            {notice.text}
          </p>
        )}
        <main className="prefs-body">
          {note ? (
            <>
              <Button
                variant="plain"
                size="small"
                onClick={() => {
                  setOpen(null);
                  void load();
                }}
              >
                <Icon name="chevron-left" size={14} /> {t.note.back}
              </Button>
              <NoteView
                note={note}
                actions={{
                  rename: (speaker, name) => act(() => call('meetings_rename_speaker', { params: { id: note.id, speaker, name } })),
                  add: (index) => act(() => call('meetings_add_tasks', { params: { id: note.id, index } })),
                  copy: async () => {
                    try {
                      const r = await call<{ markdown: string | null }>('meetings_markdown', { params: { id: note.id } });
                      if (r.markdown === null) throw new Error('gone');
                      await navigator.clipboard.writeText(r.markdown);
                      setNotice({ text: t.note.copied, error: false });
                    } catch (e) {
                      fail(e, t.note.copyFailed);
                    }
                  },
                  remove: () =>
                    setConfirm({
                      title: t.note.confirmTitle,
                      body: t.note.confirmBody,
                      run: async () => {
                        await call('meetings_delete', { params: { id: note.id } });
                        setOpen(null);
                        await load();
                      },
                    }),
                  openSettings: () => void invoke('settings_open', { anchor: 'screen.permissions' }).catch(() => undefined),
                }}
              />
            </>
          ) : (
            <>
              {waiting.length > 0 && (
                <section aria-labelledby="meet-waiting">
                  <h2 id="meet-waiting">{t.waiting.title}</h2>
                  <p className="hint">{t.waiting.keepHint}</p>
                  <ul className="list">
                    {waiting.map((w) => (
                      <li key={w.id} className="meet-row">
                        <span className="grow">{fmt(w.failed ? t.waiting.failed : t.waiting.interrupted, { date: meetingDate(w.startedAt), n: minutes(w.seconds) })}</span>
                        <Button
                          variant="secondary"
                          size="small"
                          onClick={() =>
                            void call('meeting_waiting_act', { id: w.id, keep: true })
                              .then(load)
                              .catch((e) => fail(e))
                          }
                        >
                          {t.waiting.keep}
                        </Button>
                        <Button
                          variant="destructive"
                          size="small"
                          onClick={() =>
                            setConfirm({
                              title: t.waiting.confirmTitle,
                              body: t.waiting.confirmBody,
                              run: async () => {
                                await call('meeting_waiting_act', { id: w.id, keep: false });
                                await load();
                              },
                            })
                          }
                        >
                          {t.waiting.discard}
                        </Button>
                      </li>
                    ))}
                  </ul>
                </section>
              )}
              <h2>{t.title}</h2>
              {items !== null && items.length === 0 && <p className="hint">{t.empty}</p>}
              <ul className="list">
                {(items ?? []).map((m) => (
                  <li key={m.id}>
                    <button type="button" className="meet-row meet-open" onClick={() => void show(m.id)}>
                      <span className="grow">
                        <PlainText value={meetingTitle(m.title, m.startedAt)} />
                      </span>
                      <span className="hint">
                        {meetingDate(m.startedAt)} · {fmt(t.duration, { n: minutes(m.seconds) })}
                        {m.tasks > 0 && ` · ${fmt(t.tasksCount, { n: m.tasks })}`}
                      </span>
                      <Icon name="chevron-right" size={14} />
                    </button>
                  </li>
                ))}
              </ul>
            </>
          )}
        </main>
      </div>
      {confirm && (
        <ConfirmDialog
          title={confirm.title}
          body={confirm.body}
          confirmLabel={t.note.delete}
          destructive
          onConfirm={() =>
            confirm
              .run()
              .catch((e) => fail(e))
              .finally(() => setConfirm(null))
          }
          onCancel={() => setConfirm(null)}
        />
      )}
    </>
  );
}
