import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { localDownloadProgressSchema, sttDownloadId, type BrainStatus, type SttLibrary, type SttModelEntry, type SttUse } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt, formatBytes } from '../i18n/format';
import { Badge } from '../ui/Badge';
import { Button } from '../ui/Button';
import { ConfirmDialog } from '../ui/ConfirmDialog';
import { SettingRow, SettingsGroup, RowSwitch } from '../ui/Group';
import { PlainText } from '../ui/PlainText';
import { ProgressRing } from '../ui/ProgressRing';

const t = fr.transcription;

const ERRORS: Record<string, string> = {
  unknown_model: t.errors.unknown_model,
  unavailable: t.errors.unavailable,
  personal_use: t.errors.personal_use,
  not_installed: t.errors.not_installed,
  wrong_use: t.errors.wrong_use,
  commands: t.errors.commands,
  busy: t.errors.busy,
  disk_full: t.errors.disk_full,
};

/** The brain's refusal code from an `invoke` error (`… : personal_use`). */
export const errorText = (e: unknown): string => {
  const code = typeof e === 'string' ? (e.split(/[:\s]+/).pop() ?? '') : '';
  return Object.hasOwn(ERRORS, code) ? ERRORS[code]! : t.errors.other;
};

/** A failed download's reason, as the other model downloads word it. */
const downloadError = (code: string | undefined): string =>
  code && Object.hasOwn(fr.prefs.library.errors, code) ? (fr.prefs.library.errors as Record<string, string>)[code]! : fr.prefs.library.errors.other;

const number = new Intl.NumberFormat('fr-FR', { maximumFractionDigits: 1 });

/** « Très rapide (×7,5) », from the times-real-time figure for this kind of machine. */
export function speedText(speed: SttModelEntry['speed']): string {
  const x = speed.x;
  if (x === null) return t.speed.unknown;
  const tier = x >= 10 ? t.speed.fast : x >= 3 ? t.speed.quick : x >= 1 ? t.speed.medium : t.speed.slow;
  return `${fmt(t.speedValue, { tier, x: number.format(x) })}, ${speed.measured ? t.speedMeasured : t.speedEstimated}`;
}

export function languagesText(langs: readonly string[]): string {
  if (langs.length === 1) {
    const lang = langs[0] === 'fr' ? t.languageNames.fr : langs[0] === 'en' ? t.languageNames.en : langs[0]!;
    return fmt(t.languages.one, { lang });
  }
  return fmt(langs.includes('fr') ? t.languages.many : t.languages.manyNoFr, { n: langs.length });
}

function recommendedText(uses: readonly SttUse[]): string | null {
  if (uses.length === 2) return t.recommendedFor.both;
  if (uses[0] === 'dictation') return t.recommendedFor.dictation;
  if (uses[0] === 'meetings') return t.recommendedFor.meetings;
  return null;
}

/** One line of facts: size, memory, speed, French accuracy, languages, licence. */
export function factsText(m: SttModelEntry): string {
  return [
    formatBytes(m.sizeBytes),
    m.ramMb !== null ? fmt(t.ram, { ram: formatBytes(m.ramMb * 1e6) }) : null,
    speedText(m.speed),
    m.werFr !== null ? fmt(t.werFr, { wer: number.format(m.werFr) }) : null,
    languagesText(m.languages),
    fmt(t.licence, { licence: m.licence }),
  ]
    .filter(Boolean)
    .join(' · ');
}

const downloading = (m: SttModelEntry) => m.download?.state === 'downloading' || m.download?.state === 'verifying';

/**
 * « Transcription »: the model serving dictation and meetings, and the library (download on
 * click with progress, cancel, delete). Read on mount and when a download ends (no polling).
 */
export function TranscriptionSettings() {
  const [lib, setLib] = useState<SttLibrary | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [unreachable, setUnreachable] = useState(false);
  const [showPersonal, setShowPersonal] = useState(false);
  const [deleting, setDeleting] = useState<SttModelEntry | null>(null);

  const reload = useCallback(() => {
    invoke<SttLibrary>('stt_list')
      .then((l) => {
        setLib(l);
        setUnreachable(false);
      })
      .catch(() => setUnreachable(true));
  }, []);

  useEffect(() => {
    reload();
    const off = listen<unknown>('models-local-progress', (e) => {
      const parsed = localDownloadProgressSchema.safeParse(e.payload);
      if (!parsed.success || !parsed.data.id.startsWith('stt:')) return;
      const p = parsed.data;
      setLib((l) => (l ? { ...l, models: l.models.map((m) => (sttDownloadId(m.id) === p.id ? { ...m, download: p } : m)) } : l));
      if (p.state !== 'downloading' && p.state !== 'verifying') reload();
    });
    const offBrain = listen<BrainStatus>('brain-status', (e) => e.payload.kind === 'ready' && reload());
    return () => {
      void off.then((f) => f());
      void offBrain.then((f) => f());
    };
  }, [reload]);

  const act = async (cmd: string, args: Record<string, unknown>) => {
    setError(null);
    try {
      await invoke(cmd, args);
    } catch (e) {
      setError(errorText(e));
    }
    reload();
  };

  const usable = (use: SttUse) => (lib?.models ?? []).filter((m) => m.uses.includes(use) && m.available && (m.installed || m.recommended.includes(use)));
  const chooser = (use: SttUse) => {
    const current = lib?.chosen[use] ?? '';
    const options = usable(use);
    const chosen = lib?.models.find((m) => m.id === current);
    return (
      <span className="row-controls">
        {chosen?.live && <Badge tone="accent">{t.live}</Badge>}
        <select
          value={current}
          aria-labelledby={`transcription.${use}-label`}
          disabled={!lib}
          onChange={(e) => void act('stt_choose', { usage: use, id: e.target.value })}
        >
          {options.map((m) => (
            <option key={m.id} value={m.id} disabled={!m.installed}>
              {m.recommended.includes(use) ? fmt(t.recommendedOption, { label: m.label }) : m.label}
            </option>
          ))}
        </select>
      </span>
    );
  };

  const shown = (lib?.models ?? []).filter((m) => m.use === 'product' || showPersonal || m.installed);

  return (
    <>
      <SettingsGroup title={t.uses} footer={t.commandsFooter}>
        <SettingRow id="transcription.dictation" label={t.dictation} hint={t.dictationHint} control={chooser('dictation')} />
        <SettingRow id="transcription.meetings" label={t.meetings} hint={t.meetingsHint} control={chooser('meetings')} />
      </SettingsGroup>

      <SettingsGroup id="transcription.library" title={t.library}>
        <SettingRow
          id="transcription.personal"
          label={t.showPersonal}
          hint={t.showPersonalHint}
          control={<RowSwitch rowId="transcription.personal" checked={showPersonal} onChange={setShowPersonal} />}
        />
        <div aria-live="polite">
          <p className="hint">
            {t.libraryHint}
            {lib?.freeBytes != null && <> {fmt(t.free, { size: formatBytes(lib.freeBytes) })}</>}
          </p>
          {unreachable && <p className="ui-error">{t.unavailableBrain}</p>}
          {error && <p className="ui-error">{error}</p>}
        </div>
        <ul className="list">
          {shown.map((m) => {
            const rec = recommendedText(m.recommended);
            const pct = m.download?.totalBytes ? Math.floor((m.download.receivedBytes / m.download.totalBytes) * 100) : 0;
            return (
              <li key={m.id} className="list-row" id={`transcription.model_${m.id}`}>
                <div className="list-main">
                  <span>
                    <PlainText value={m.label} />
                  </span>
                  <span className="muted">{factsText(m)}</span>
                  <span className="row-controls">
                    {rec && <Badge tone="accent">{rec}</Badge>}
                    {m.live && <Badge tone="accent">{t.live}</Badge>}
                    {m.installed && <Badge tone="ok">{t.installed}</Badge>}
                    {m.use === 'personal' && <Badge tone="warn">{t.personalUse}</Badge>}
                    {!m.fits && <Badge tone="warn">{t.tooBig}</Badge>}
                    {!m.available && <Badge tone="neutral">{t.unavailable}</Badge>}
                    {m.commands && <Badge tone="neutral">{t.commands}</Badge>}
                  </span>
                  {m.download?.state === 'error' && <span className="ui-error">{downloadError(m.download.error)}</span>}
                </div>
                <div className="list-actions">
                  {downloading(m) ? (
                    <span className="row-controls">
                      <ProgressRing value={pct / 100} label={fmt(t.progress, { pct })} />
                      <Button variant="secondary" onClick={() => void act('stt_cancel', { id: m.id })}>
                        {t.cancel}
                      </Button>
                    </span>
                  ) : m.installed ? (
                    !m.commands && (
                      <Button variant="destructive" onClick={() => setDeleting(m)}>
                        {t.delete}
                      </Button>
                    )
                  ) : (
                    m.available && (
                      <Button variant="secondary" onClick={() => void act('stt_download', { id: m.id, acceptPersonal: m.use === 'personal' })}>
                        {m.use === 'personal' ? t.downloadPersonal : fmt(t.download, { size: formatBytes(m.missingBytes) })}
                      </Button>
                    )
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      </SettingsGroup>

      {deleting && (
        <ConfirmDialog
          destructive
          title={fmt(t.deleteTitle, { label: deleting.label })}
          body={t.deleteBody}
          confirmLabel={t.delete}
          onCancel={() => setDeleting(null)}
          onConfirm={async () => {
            const id = deleting.id;
            setDeleting(null);
            await act('stt_delete', { id });
          }}
        />
      )}
    </>
  );
}
