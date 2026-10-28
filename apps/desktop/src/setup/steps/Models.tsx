import { useCallback, useEffect, useRef, useState } from 'react';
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
import { OpenRouterPicker } from '../../agent/OpenRouterPicker';
import { PresetPicker } from '../../agent/PresetPicker';
import {
  CLOUD_ROLES,
  KEYED_PROVIDERS,
  customFromOpenRouter,
  parseCatalog,
  parseOpenRouterModels,
  readCustomModels,
  readRoles,
  rolesForPreset,
  type Catalog,
  type CloudRole,
  type CustomModel,
  type KeyedProvider,
  type OpenRouterModel,
  type RolesConfig,
} from '../../agent/modelSettingsLogic';
import { Badge } from '../../ui/Badge';
import { Button } from '../../ui/Button';
import { PlainText } from '../../ui/PlainText';
import { ProgressRing } from '../../ui/ProgressRing';
import { customRoles, MODEL_NAME_MAX, providersOf, recommendedDownloads, requiredProviders } from '../requirements';
import { StepFrame, type Nav } from '../StepFrame';

const t = fr.setup.models;
/** Categories shown, without model names: « Pro » holds both premium presets (Anthropic or OpenAI). */
const CARDS = ['openrouter', 'economique', 'premium', 'local', 'custom'] as const;
type Card = (typeof CARDS)[number];
type Pro = 'premium' | 'premium_openai';
/** « Personnalisé » offers OpenRouter first: one key, every model. */
const CUSTOM_PROVIDERS: readonly KeyedProvider[] = ['openrouter', ...KEYED_PROVIDERS.filter((p) => p !== 'openrouter')];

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
  onPreset: (p: PresetId | 'custom') => void;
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
  const [pro, setPro] = useState<Pro>(preset === 'premium_openai' ? 'premium_openai' : 'premium');
  // « Personnalisé » opened (its model is saved by « Utiliser ce modèle »), and the saved roles.
  const [customOpen, setCustomOpen] = useState(preset === 'custom');
  const [roles, setRoles] = useState<RolesConfig | null>(null);
  const [provider, setProvider] = useState<KeyedProvider>('openrouter');
  const [model, setModel] = useState('');
  const [modelInvalid, setModelInvalid] = useState(false);
  const [custom, setCustom] = useState<CustomModel[]>([]);
  const [openRouter, setOpenRouter] = useState<OpenRouterModel[] | null>(null);
  const [openRouterFailed, setOpenRouterFailed] = useState(false);
  // Picks run one after another, each from the roles the previous one saved.
  const picks = useRef<Promise<void>>(Promise.resolve());
  const latestRoles = useRef<RolesConfig | null>(null);
  const hasOpenRouterKey = keys.openrouter === true;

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
    invoke<unknown>('settings_get', { key: 'models.roles' })
      .then((v) => {
        const r = readRoles(v);
        // A pick saved before this read answered stays shown.
        setRoles((cur) => cur ?? r);
        latestRoles.current ??= r;
        const general = r.general;
        if (general && (CUSTOM_PROVIDERS as readonly string[]).includes(general.provider)) {
          setProvider(general.provider as KeyedProvider);
          setModel(general.model);
        }
      })
      .catch(() => undefined);
    invoke<unknown>('settings_get', { key: 'models.custom' })
      .then((v) => setCustom(readCustomModels(v)))
      .catch(() => undefined);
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

  // OpenRouter's public list, once its key is saved in « Personnalisé ».
  useEffect(() => {
    if (!customOpen || !hasOpenRouterKey || openRouter !== null || openRouterFailed) return;
    invoke<unknown>('models_openrouter_catalog')
      .then((v) => setOpenRouter(parseOpenRouterModels(v)))
      .catch(() => setOpenRouterFailed(true));
  }, [customOpen, hasOpenRouterKey, openRouter, openRouterFailed]);

  const save = async (id: PresetId | 'custom', next: RolesConfig) => {
    try {
      await invoke('setup_set', { key: 'models.roles', value: next });
      await invoke('setup_set', { key: 'models.preset', value: id });
      setRoles(next);
      latestRoles.current = next;
      setFailed(false);
      setKeysLater(false);
      onPreset(id);
      return true;
    } catch {
      setFailed(true);
      return false;
    }
  };
  const choose = (card: Card, variant: Pro = pro) => {
    setCustomOpen(card === 'custom');
    if (card === 'custom' || !catalog) return;
    const id = card === 'premium' ? variant : card;
    const next = rolesForPreset(catalog, id);
    if (!next) return setFailed(true);
    void save(id, next);
  };
  // The core adds this one entry to `models.custom`, keeping the owner's other models.
  /** `true` once the model and the role are saved. */
  const pickOpenRouter = async (role: CloudRole, m: OpenRouterModel): Promise<boolean> => {
    const entry = customFromOpenRouter(m);
    try {
      await invoke('setup_add_openrouter_model', { entry });
      setCustom((list) => [...list.filter((c) => !(c.provider === entry.provider && c.model === entry.model)), entry]);
    } catch {
      setFailed(true);
      return false;
    }
    // A pick before the first read answered keeps the stored roles of the other roles.
    latestRoles.current ??= await invoke<unknown>('settings_get', { key: 'models.roles' })
      .then(readRoles)
      .catch(() => null);
    const base = latestRoles.current ?? { general: null, complex: null, vision: null };
    return save('custom', { ...base, [role]: { provider: 'openrouter', model: m.id } });
  };
  const useCustom = () => {
    const next = customRoles(provider, model, roles?.vision ?? null);
    setModelInvalid(next === null);
    if (next) void save('custom', next);
  };

  const neededAll =
    preset === 'custom' ? (roles ? providersOf(roles) : []) : catalog && preset ? requiredProviders(catalog, preset) : [];
  // « Personnalisé » shows the OpenRouter key itself.
  const needed = customOpen ? neededAll.filter((p) => p !== 'openrouter') : neededAll;
  const missingKeys = neededAll.some((p) => keys[p] !== true);
  const selected: Card | null = customOpen ? 'custom' : preset === 'premium_openai' ? 'premium' : preset;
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
        selected={selected}
        onSelect={(id) => choose(id as Card)}
        cards={CARDS.map((id) => ({
          id,
          title: t.presets[id].title,
          hint: t.presets[id].hint,
          badge: id === 'openrouter' ? t.recommended : undefined,
          extra:
            id === 'premium' && selected === 'premium' ? (
              <span className="segmented" role="group" aria-label={t.vendor} onClick={(e) => e.stopPropagation()}>
                {(['premium', 'premium_openai'] as const).map((v) => (
                  <button
                    key={v}
                    type="button"
                    aria-pressed={pro === v}
                    onClick={() => {
                      setPro(v);
                      choose('premium', v);
                    }}
                  >
                    {v === 'premium' ? fr.prefs.preset.premiumClaude : fr.prefs.preset.premiumOpenai}
                  </button>
                ))}
              </span>
            ) : undefined,
        }))}
      />

      {customOpen && (
        <section className="setup-section" aria-labelledby="setup-custom">
          <h2 id="setup-custom" className="setup-subtitle">
            {t.presets.custom.title}
          </h2>
          <p className="ui-hint">{t.custom.openrouterKey}</p>
          <KeyInput field={{ kind: 'builtin', provider: 'openrouter' }} present={hasOpenRouterKey} removable={false} onSaved={reloadKeys} />
          {hasOpenRouterKey && (
            <>
              <h3 className="setup-subtitle">{t.custom.pickTitle}</h3>
              {CLOUD_ROLES.map((role) => {
                const chosen = roles?.[role];
                const entry = chosen && custom.find((c) => c.provider === chosen.provider && c.model === chosen.model);
                // The active model as the field's value: OpenRouter's listing, else its saved entry.
                const value: OpenRouterModel | null = chosen
                  ? ((chosen.provider === 'openrouter' ? openRouter?.find((m) => m.id === chosen.model) : undefined) ?? {
                      id: chosen.model,
                      label: entry?.label ?? chosen.model,
                      vision: entry?.vision ?? false,
                      priceInPerM: entry?.priceInPerM ?? null,
                      priceOutPerM: entry?.priceOutPerM ?? null,
                    })
                  : null;
                return (
                  <div key={role} className="role-row">
                    <span className="role-label">{fr.prefs.roles[role]}</span>
                    <div className="role-body">
                      <OpenRouterPicker
                        role={role}
                        models={openRouter ?? []}
                        value={value}
                        failed={openRouterFailed}
                        onRetry={() => setOpenRouterFailed(false)}
                        label={fmt(fr.prefs.openrouter.pickerLabel, { role: fr.prefs.roles[role] })}
                        onPick={(m) => {
                          const done = picks.current.then(() => pickOpenRouter(role, m));
                          picks.current = done.then(() => undefined);
                          return done;
                        }}
                      />
                    </div>
                  </div>
                );
              })}
            </>
          )}
          <h3 className="setup-subtitle">{t.custom.otherService}</h3>
          <div className="setup-custom">
            <label className="field">
              {t.custom.provider}
              <select value={provider} onChange={(e) => setProvider(e.target.value as KeyedProvider)}>
                {CUSTOM_PROVIDERS.map((p) => (
                  <option key={p} value={p}>
                    {fr.providers[p]}
                  </option>
                ))}
              </select>
            </label>
            <label className="field grow">
              {t.custom.model}
              <input
                type="text"
                value={model}
                maxLength={MODEL_NAME_MAX}
                spellCheck={false}
                autoComplete="off"
                placeholder={t.custom.modelPlaceholder}
                aria-invalid={modelInvalid || undefined}
                onChange={(e) => {
                  setModel(e.target.value);
                  setModelInvalid(false);
                }}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault();
                    useCustom();
                  }
                }}
              />
            </label>
            <Button variant="secondary" onClick={useCustom}>
              {t.custom.use}
            </Button>
          </div>
          {modelInvalid && (
            <p className="ui-error" role="alert">
              {t.custom.modelInvalid}
            </p>
          )}
          {preset === 'custom' && !modelInvalid && (
            <p className="ui-hint" role="status">
              {t.custom.saved}
            </p>
          )}
          {preset === 'custom' && !roles?.vision && <p className="ui-hint">{t.custom.noVision}</p>}
          {provider === 'openrouter' && <p className="ui-hint">{t.custom.openrouter}</p>}
          <p className="ui-hint">{t.custom.other}</p>
          <Button variant="plain" size="small" onClick={() => void invoke('settings_open', { anchor: 'models.roles' }).catch(() => undefined)}>
            {t.custom.openSettings}
          </Button>
        </section>
      )}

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
