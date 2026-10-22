import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import {
  VOICE_PACK_DOWNLOAD_ID,
  localDownloadProgressSchema,
  type BrainStatus,
  type LocalDownloadProgress,
  type PresetId,
  type VoicePackDownloadResult,
  type VoicePackStatus,
} from '@ifa/protocol';
import { displayText } from '../../graph/text';
import fr from '../../i18n/fr.json';
import { fmt, formatBytes } from '../../i18n/format';
import type { LibraryInfo } from '../../agent/LocalLibrary';
import { KeyInput } from '../../agent/ModelSettings';
import { PresetPicker } from '../../agent/PresetPicker';
import { parseCatalog, rolesForPreset, type Catalog } from '../../agent/modelSettingsLogic';
import { Badge } from '../../ui/Badge';
import { Button } from '../../ui/Button';
import { PlainText } from '../../ui/PlainText';
import { ProgressRing } from '../../ui/ProgressRing';
import { recommendedDownloads, requiredProviders } from '../requirements';
import { StepFrame, type Nav } from '../StepFrame';

const t = fr.setup.models;
const SETUP_PRESETS = ['economique', 'premium', 'premium_openai', 'local'] as const;

interface Row {
  id: string;
  name: string;
  /** Untrusted (Hugging Face metadata): shown through `PlainText`. */
  external: boolean;
  sizeBytes: number;
  license: string | null;
  required: boolean;
  verified: boolean;
}

function rowsOf(lib: LibraryInfo | null, pack: VoicePackStatus | null, preset: PresetId | 'custom', voiceSkipped: boolean): Row[] {
  if (!lib) return [];
  return recommendedDownloads(lib, preset, voiceSkipped).flatMap((d): Row[] => {
    if (d.id === VOICE_PACK_DOWNLOAD_ID) {
      if (!pack) return [];
      return [{ id: d.id, name: t.voicePack, external: false, sizeBytes: pack.missingBytes, license: t.voicePackLicense, required: false, verified: pack.missingBytes === 0 }];
    }
    const m = lib.models.find((x) => x.id === d.id);
    if (!m) return [];
    return [{ id: m.id, name: m.label, external: true, sizeBytes: m.sizeBytes ?? 0, license: m.license, required: d.required, verified: m.installed && m.verified }];
  });
}

/** Text of a download error code (`hash_mismatch`, `disk_full`, `busy`…). */
export function downloadErrorText(code: string): string {
  const errors: Record<string, string> = fr.prefs.library.errors;
  return Object.hasOwn(errors, code) ? errors[code]! : errors.other!;
}

/** The voice pack keeps 1 GiB free on top of its files (brain `models.voice_pack.download`). */
const PACK_MARGIN = 1024 ** 3;

const pctOf = (p: LocalDownloadProgress | undefined): number | null =>
  p?.state === 'downloading' && p.totalBytes ? p.receivedBytes / p.totalBytes : null;

/** Models screen: preset cards, the keys this preset needs, the recommended downloads (started on
 *  « Continuer », never on mount). */
export function Models({
  nav,
  onNext,
  preset,
  onPreset,
  voiceSkipped,
}: {
  nav: Nav;
  onNext: () => void;
  preset: PresetId | 'custom' | null;
  onPreset: (p: PresetId) => void;
  voiceSkipped: boolean;
}) {
  const [catalog, setCatalog] = useState<Catalog | null>(null);
  const [keys, setKeys] = useState<Record<string, boolean>>({});
  const [lib, setLib] = useState<LibraryInfo | null>(null);
  const [pack, setPack] = useState<VoicePackStatus | null>(null);
  const [progress, setProgress] = useState<Record<string, LocalDownloadProgress>>({});
  const [unticked, setUnticked] = useState<ReadonlySet<string>>(new Set());
  const [keysLater, setKeysLater] = useState(false);
  const [failed, setFailed] = useState(false);
  // Last error per download row: a failed progress event or a refused start.
  const [errors, setErrors] = useState<Record<string, string>>({});

  const reloadKeys = useCallback(() => {
    invoke<Record<string, boolean>>('provider_keys_status')
      .then((k) => setKeys(k ?? {}))
      .catch(() => undefined);
  }, []);
  const reloadFiles = useCallback(() => {
    invoke<LibraryInfo>('models_local_library')
      .then(setLib)
      .catch(() => undefined);
    invoke<VoicePackStatus>('voice_pack_status')
      .then((s) => {
        setPack(s);
        // Nothing runs any more (the brain restarted mid-download): the row offers its download again.
        if (!s.downloading)
          setProgress((all) => {
            const { [VOICE_PACK_DOWNLOAD_ID]: p, ...rest } = all;
            return p?.state === 'downloading' || p?.state === 'verifying' ? rest : all;
          });
      })
      .catch(() => undefined);
  }, []);

  const loadCatalog = useCallback(() => {
    invoke<unknown>('models_catalog')
      .then((c) => {
        setCatalog(parseCatalog(c));
        setFailed(false);
      })
      .catch(() => setFailed(true));
  }, []);

  useEffect(() => {
    loadCatalog();
    reloadKeys();
    reloadFiles();
    const offBrain = listen<BrainStatus>('brain-status', (e) => {
      if (e.payload.kind !== 'ready') return;
      // A new brain runs no download.
      setProgress({});
      loadCatalog();
      reloadFiles();
    });
    const off = listen<unknown>('models-local-progress', (e) => {
      const parsed = localDownloadProgressSchema.safeParse(e.payload);
      if (!parsed.success) return;
      const p = parsed.data;
      setProgress((all) => ({ ...all, [p.id]: p }));
      if (p.state === 'error') setErrors((all) => ({ ...all, [p.id]: p.error ?? 'other' }));
      if (p.state === 'done') reloadFiles();
    });
    return () => {
      void off.then((f) => f());
      void offBrain.then((f) => f());
    };
  }, [loadCatalog, reloadKeys, reloadFiles]);

  const choose = async (id: PresetId) => {
    if (!catalog) return;
    const roles = rolesForPreset(catalog, id);
    if (!roles) return setFailed(true);
    try {
      await invoke('setup_set', { key: 'models.roles', value: roles });
      await invoke('setup_set', { key: 'models.preset', value: id });
      setFailed(false);
      setKeysLater(false);
      onPreset(id);
    } catch {
      setFailed(true);
    }
  };

  const needed = catalog && preset && preset !== 'custom' ? requiredProviders(catalog, preset) : [];
  const missingKeys = needed.some((p) => keys[p] !== true);
  const rows = preset ? rowsOf(lib, pack, preset, voiceSkipped) : [];
  const ticked = (r: Row) => r.required || !unticked.has(r.id);
  const toFetch = rows.filter((r) => !r.verified && ticked(r));
  // Ifa answers locally while keys wait only if the recommended local model is installed or ticked.
  const localLlm = lib?.models.find((m) => m.source === 'recommended' && m.recommended && (m.group ?? 'llm') === 'llm');
  const localComing = !!localLlm && (localLlm.installed || rows.some((r) => r.id === localLlm.id && ticked(r)));
  const total = toFetch.reduce((n, r) => n + r.sizeBytes, 0);

  const free = lib?.freeBytes ?? null;
  const need = total + (toFetch.some((r) => r.id === VOICE_PACK_DOWNLOAD_ID) ? PACK_MARGIN : 0);
  const fail = (id: string, code: string) => setErrors((all) => ({ ...all, [id]: code }));
  const startOne = (r: Row) => {
    setErrors(({ [r.id]: _, ...rest }) => rest);
    if (r.id === VOICE_PACK_DOWNLOAD_ID) {
      void invoke<VoicePackDownloadResult>('voice_pack_download')
        .then((res) => 'error' in res && fail(r.id, res.error))
        .catch(() => fail(r.id, 'other'));
    } else {
      // The brain answers `…: <code>` (`busy`, `disk_full`…).
      void invoke('models_local_download', { params: { id: r.id } }).catch((e) => fail(r.id, String(e).replace(/^.*?:\s*/, '')));
    }
  };
  const next = () => {
    for (const r of toFetch) {
      const p = progress[r.id];
      if (p?.state === 'downloading' || p?.state === 'verifying') continue;
      startOne(r);
    }
    onNext();
  };

  return (
    <StepFrame title={t.title} body={t.body} nav={nav} onNext={next} nextDisabled={!preset || (missingKeys && !keysLater)} top>
      {failed && (
        <p className="ui-error" role="alert">
          {catalog ? fr.prefs.saveFailed : t.unavailable}{' '}
          {!catalog && (
            <Button variant="plain" size="small" onClick={loadCatalog}>
              {t.retry}
            </Button>
          )}
        </p>
      )}
      <PresetPicker
        label={t.presetsLabel}
        selected={preset}
        onSelect={(id) => void choose(id as PresetId)}
        cards={SETUP_PRESETS.map((id) => ({
          id,
          title: t.presets[id].title,
          hint: t.presets[id].hint,
          badge: id === 'economique' ? t.recommended : undefined,
        }))}
      />

      {needed.length > 0 && (
        <section className="setup-section" aria-labelledby="setup-keys">
          <h2 id="setup-keys" className="setup-subtitle">
            {t.keysTitle}
          </h2>
          <p className="ui-hint">{t.keysHint}</p>
          {needed.map((p) => (
            <KeyInput key={p} field={{ kind: 'builtin', provider: p }} present={keys[p] === true} removable={false} onSaved={reloadKeys} />
          ))}
          {missingKeys &&
            (keysLater ? (
              <p className="ui-hint" role="status">
                {localComing ? t.keysLaterNote : t.keysLaterNoLocal}
              </p>
            ) : (
              <Button variant="plain" size="small" onClick={() => setKeysLater(true)}>
                {t.keysLater}
              </Button>
            ))}
        </section>
      )}

      {preset && (
        <section className="setup-section" aria-labelledby="setup-downloads">
          <h2 id="setup-downloads" className="setup-subtitle">
            {t.downloadsTitle}
          </h2>
          <p className="ui-hint">{t.downloadsHint}</p>
          <ul className="setup-downloads">
            {rows.map((r) => {
              const p = progress[r.id];
              const busy = p?.state === 'downloading' || p?.state === 'verifying';
              const label = r.external ? displayText(r.name, 80) : r.name;
              return (
                <li key={r.id} className="setup-download">
                  <input
                    type="checkbox"
                    checked={r.verified || ticked(r)}
                    disabled={r.required || r.verified || busy}
                    aria-label={fmt(t.include, { name: label })}
                    onChange={(e) =>
                      setUnticked((s) => {
                        const n = new Set(s);
                        if (e.target.checked) n.delete(r.id);
                        else n.add(r.id);
                        return n;
                      })
                    }
                  />
                  <span className="setup-download-main">
                    <span className="setup-download-name">{r.external ? <PlainText value={r.name} max={80} /> : r.name}</span>
                    <span className="ui-hint">
                      {r.sizeBytes > 0 && `${formatBytes(r.sizeBytes)} · `}
                      {r.license ? r.external ? <PlainText value={r.license} max={40} /> : r.license : t.licenseUnknown}
                    </span>
                  </span>
                  {r.required && <Badge tone="neutral">{t.required}</Badge>}
                  {r.verified && <Badge tone="ok">{fr.prefs.library.verified}</Badge>}
                  {busy && <ProgressRing value={pctOf(p)} label={label} />}
                  {errors[r.id] && !busy && (
                    <span className="setup-download-error" role="alert">
                      <span className="ui-error">{fmt(t.failed, { reason: downloadErrorText(errors[r.id]!) })}</span>
                      <Button variant="secondary" size="small" onClick={() => startOne(r)}>
                        {t.retry}
                      </Button>
                    </span>
                  )}
                </li>
              );
            })}
          </ul>
          <p className="setup-total">
            {toFetch.length === 0
              ? t.nothing
              : free !== null
                ? fmt(t.total, { size: formatBytes(total), free: formatBytes(free) })
                : fmt(t.totalNoFree, { size: formatBytes(total) })}
          </p>
          {free !== null && need > free && (
            <p className="ui-error" role="alert">
              {fmt(t.notEnoughSpace, { size: formatBytes(need - free) })}
            </p>
          )}
        </section>
      )}
    </StepFrame>
  );
}
