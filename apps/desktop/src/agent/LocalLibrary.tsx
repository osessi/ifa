import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { localDownloadProgressSchema, type LocalDownloadProgress, type LocalLibraryEntry, type TierId } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { SettingsGroup } from '../ui/Group';
import { fmt, formatBytes } from '../i18n/format';
import { Button } from '../ui/Button';

export interface LibraryInfo {
  tier: TierId;
  detectedTier: TierId;
  models: LocalLibraryEntry[];
  freeBytes: number | null;
}

/** Applique une progression reçue à la fiche concernée. */
export function withProgress(lib: LibraryInfo, p: LocalDownloadProgress): LibraryInfo {
  return { ...lib, models: lib.models.map((m) => (m.id === p.id ? { ...m, download: p } : m)) };
}

const errorText = (code: string | undefined): string =>
  (fr.prefs.library.errors as Record<string, string>)[code ?? 'other'] ?? fr.prefs.library.errors.other;

/** Message d'erreur de la bibliothèque : le cerveau rend le code (`invalid_ref`, `busy`…). */
const errorOf = (e: unknown): string => errorText(typeof e === 'string' ? e.replace(/^.*?:\s*/, '') : undefined);

function Progress({ p }: { p: LocalDownloadProgress }) {
  if (p.state === 'verifying') return <span className="muted">{fr.prefs.library.verifying}</span>;
  if (p.state === 'error') return <span className="note-error">{errorText(p.error)}</span>;
  if (p.state !== 'downloading') return null;
  const pct = p.totalBytes ? Math.floor((p.receivedBytes / p.totalBytes) * 100) : null;
  return (
    <span className="progress">
      <progress max={100} value={pct ?? undefined} aria-label={fr.prefs.library.download} />
      <span className="muted">{pct !== null ? fmt(fr.prefs.library.percent, { pct }) : formatBytes(p.receivedBytes)}</span>
    </span>
  );
}

/**
 * Bibliothèque des modèles locaux : modèles recommandés pour cette machine, téléchargement à la
 * demande avec progression, interruption, suppression, et ajout d'un GGUF de Hugging Face.
 */
export function LocalLibrary({ onChanged }: { onChanged: () => void }) {
  const [lib, setLib] = useState<LibraryInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [ref, setRef] = useState('');

  const reload = () =>
    invoke<LibraryInfo>('models_local_library')
      .then((l) => {
        setLib(l);
        setError(null);
      })
      .catch(() => setError(fr.prefs.brainUnavailable));

  useEffect(() => {
    void reload();
    const off = listen<unknown>('models-local-progress', (e) => {
      const parsed = localDownloadProgressSchema.safeParse(e.payload);
      if (!parsed.success) return;
      const p = parsed.data;
      setLib((l) => (l ? withProgress(l, p) : l));
      if (p.state === 'done' || p.state === 'cancelled') {
        void reload();
        onChanged();
      }
    });
    return () => void off.then((f) => f());
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const act = async (cmd: string, args: Record<string, unknown>) => {
    setError(null);
    try {
      await invoke(cmd, args);
    } catch (e) {
      setError(errorOf(e));
    }
    void reload();
    onChanged();
  };

  const addCustom = () => {
    const v = ref.trim();
    if (!v) return;
    const params = /^https?:\/\//i.test(v)
      ? { url: v }
      : (() => {
          const i = v.lastIndexOf('/');
          return i > 0 ? { repo: v.slice(0, i), file: v.slice(i + 1) } : { url: v };
        })();
    setRef('');
    void act('models_local_download', { params });
  };

  return (
    <SettingsGroup id="models.library" title={fr.prefs.library.title}>
      <p className="hint">
        {fr.prefs.library.hint}
        {lib?.freeBytes != null && <> {fmt(fr.prefs.library.free, { size: formatBytes(lib.freeBytes) })}</>}
      </p>
      {error && <p className="note note-error">{error}</p>}
      <ul className="list">
        {lib?.models.map((m) => {
          const downloading = m.download?.state === 'downloading' || m.download?.state === 'verifying';
          return (
            <li key={m.id} className="list-row">
              <div className="list-main">
                <span>{m.label}</span>
                <span className="muted">
                  {m.sizeBytes ? formatBytes(m.sizeBytes) : ''}
                  {m.recommended && <span className="tag">{fr.prefs.library.recommended}</span>}
                  {!m.fits && <span className="tag tag-warn">{fr.prefs.library.tooBig}</span>}
                  {m.installed && <span className="tag tag-ok">{fr.prefs.library.installed}</span>}
                  {m.installed && (
                    <span className={m.verified ? 'tag tag-ok' : 'tag'}>{m.verified ? fr.prefs.library.verified : fr.prefs.library.computed}</span>
                  )}
                </span>
                {m.download && <Progress p={m.download} />}
              </div>
              <div className="list-actions">
                {downloading ? (
                  <button type="button" className="btn" onClick={() => void act('models_local_cancel', { id: m.id })}>
                    {fr.prefs.library.cancel}
                  </button>
                ) : m.installed ? (
                  <Button variant="destructive" onClick={() => void act('models_local_delete', { id: m.id })}>
                    {fr.prefs.library.delete}
                  </Button>
                ) : (
                  <button type="button" className="btn" onClick={() => void act('models_local_download', { params: { id: m.id } })}>
                    {fr.prefs.library.download}
                  </button>
                )}
              </div>
            </li>
          );
        })}
      </ul>
      <form
        className="inline-form"
        onSubmit={(e) => {
          e.preventDefault();
          addCustom();
        }}
      >
        <label className="field grow">
          <span>{fr.prefs.library.addTitle}</span>
          <input type="text" value={ref} placeholder={fr.prefs.library.addPlaceholder} onChange={(e) => setRef(e.target.value)} />
        </label>
        <button type="submit" className="btn" disabled={!ref.trim()}>
          {fr.prefs.library.addButton}
        </button>
      </form>
    </SettingsGroup>
  );
}
