import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { TIER_IDS, modelsStatusSchema, type BrainStatus, type ModelsStatus, type PresetId } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt, formatUsd } from '../i18n/format';
import { LocalLibrary, type LibraryInfo } from './LocalLibrary';
import {
  CLOUD_ROLES,
  OTHER_MODEL_PROVIDERS,
  costTotals,
  fallbackNote,
  isAllowedBaseUrl,
  isAllowedOllamaUrl,
  keyFields,
  localDay,
  optionKey,
  parseCatalog,
  readCustomModels,
  readRoles,
  roleOptions,
  rolesForPreset,
  setReplyChannel,
  withCustomModel,
  type Catalog,
  type CloudRole,
  type CustomModel,
  type KeyField,
  type ReplyChannels,
  type RoleChoice,
  type RolesConfig,
  type UsageRow,
} from './modelSettingsLogic';

/** La lecture à voix haute arrive avec l'étape 2a (Task 12). */
const VOICE_AVAILABLE = false;
/** Paliers proposés (CUDA et Vulkan réservés à l'étape 11). */
const CHOOSABLE_TIERS = TIER_IDS.filter((t) => !t.startsWith('cuda') && !t.startsWith('vulkan'));
const PROFILES = ['auto', 'reactive', 'ultralight'] as const;
const OTHER = '__other__';

interface CustomProvider {
  slug: string;
  origin: string;
}

interface State {
  catalog: Catalog;
  status: ModelsStatus | null;
  roles: RolesConfig;
  preset: string | null;
  custom: CustomModel[];
  keys: Record<string, boolean>;
  customProviders: CustomProvider[] | null;
  customKeys: Record<string, boolean>;
  ollamaUrl: string;
  dashscopeOrigin: string | null;
  replies: ReplyChannels;
  cap: number | null;
  usage: UsageRow[];
  localModel: string | null;
  localEnabled: boolean;
  tierOverride: string | null;
  profile: string;
  installed: { id: string; label: string }[];
}

const providerLabel = (id: string): string => (fr.providers as Record<string, string>)[id] ?? id;
const getSetting = (key: string) => invoke<unknown>('settings_get', { key });
const setSetting = (key: string, value: unknown) => invoke('settings_set', { key, value });

async function load(): Promise<State> {
  const [catalog, status, roles, preset, custom, keys, cps, cpKeys, ollama, dashscope, text, voice, cap, usage, localModel, localEnabled, tier, profile, library] =
    await Promise.allSettled([
      invoke<unknown>('models_catalog'),
      invoke<unknown>('models_status'),
      getSetting('models.roles'),
      getSetting('models.preset'),
      getSetting('models.custom'),
      invoke<Record<string, boolean>>('provider_keys_status'),
      invoke<CustomProvider[] | null>('custom_providers_get'),
      invoke<Record<string, boolean>>('custom_provider_keys_status'),
      getSetting('models.ollama.base_url'),
      invoke<string | null>('dashscope_endpoint_get'),
      getSetting('agent.reply_text'),
      getSetting('agent.reply_voice'),
      getSetting('models.daily_cap_usd'),
      invoke<{ rows: UsageRow[] }>('usage_summary', { days: 30 }),
      getSetting('models.local.model'),
      getSetting('models.local.enabled'),
      getSetting('models.local.tier_override'),
      getSetting('resources.profile'),
      invoke<LibraryInfo>('models_local_library'),
    ]);
  // Sans catalogue ni rôles, le cerveau n'est pas prêt : rien à montrer.
  if (catalog.status === 'rejected' || roles.status === 'rejected') throw new Error('cerveau indisponible');
  const value = <T,>(r: PromiseSettledResult<T>, fallback: T): T => (r.status === 'fulfilled' ? r.value : fallback);
  const parsedStatus = modelsStatusSchema.safeParse(value(status, null));
  const capValue = value(cap, null);
  const lib = value<LibraryInfo | null>(library, null);
  return {
    catalog: parseCatalog(catalog.value),
    status: parsedStatus.success ? parsedStatus.data : null,
    roles: readRoles(roles.value),
    preset: typeof value(preset, null) === 'string' ? (value(preset, null) as string) : null,
    custom: readCustomModels(value(custom, null)),
    keys: value(keys, {}),
    customProviders: value(cps, null),
    customKeys: value(cpKeys, {}),
    ollamaUrl: typeof value(ollama, null) === 'string' ? (value(ollama, null) as string) : '',
    dashscopeOrigin: value(dashscope, null),
    replies: { text: value(text, null) !== false, voice: value(voice, null) !== false },
    cap: typeof capValue === 'number' && Number.isFinite(capValue) ? capValue : null,
    usage: value(usage, { rows: [] }).rows,
    localModel: typeof value(localModel, null) === 'string' ? (value(localModel, null) as string) : null,
    localEnabled: value(localEnabled, null) !== false,
    tierOverride: typeof value(tier, null) === 'string' ? (value(tier, null) as string) : null,
    profile: typeof value(profile, null) === 'string' ? (value(profile, null) as string) : 'auto',
    installed: lib ? lib.models.filter((m) => m.installed).map((m) => ({ id: m.id, label: m.label })) : [],
  };
}

/** Champ de clé : la valeur reste dans le champ (jamais dans l'état React) et part au cœur. */
function KeyInput({ field, present, onSaved }: { field: KeyField; present: boolean; onSaved: () => void }) {
  const input = useRef<HTMLInputElement>(null);
  const [error, setError] = useState(false);
  const name = field.kind === 'builtin' ? providerLabel(field.provider) : field.slug;
  const save = async () => {
    const el = input.current;
    if (!el || !el.value.trim()) return;
    const key = el.value;
    el.value = '';
    setError(false);
    try {
      if (field.kind === 'builtin') await invoke('provider_key_set', { provider: field.provider, key });
      else await invoke('custom_provider_key_set', { slug: field.slug, key });
    } catch {
      setError(true);
    }
    onSaved();
  };
  const remove = async () => {
    try {
      if (field.kind === 'builtin') await invoke('provider_key_delete', { provider: field.provider });
      else await invoke('custom_provider_key_delete', { slug: field.slug });
    } catch {
      setError(true);
    }
    onSaved();
  };
  return (
    <form
      className="key-row"
      onSubmit={(e) => {
        e.preventDefault();
        void save();
      }}
    >
      <span className="key-name">{name}</span>
      <span className={present ? 'tag tag-ok' : 'tag'}>{present ? fr.prefs.keys.present : fr.prefs.keys.absent}</span>
      <input
        ref={input}
        type="password"
        className="grow"
        autoComplete="off"
        spellCheck={false}
        placeholder={fr.prefs.keys.placeholder}
        aria-label={fmt(fr.prefs.keys.fieldLabel, { placeholder: fr.prefs.keys.placeholder, name })}
      />
      <button type="submit" className="btn">
        {fr.prefs.save}
      </button>
      {present && (
        <button type="button" className="btn btn-danger" onClick={() => void remove()} title={fr.prefs.keys.delete}>
          {fr.prefs.remove}
        </button>
      )}
      {error && <span className="note-error">{fr.prefs.saveFailed}</span>}
    </form>
  );
}

/** « Autre modèle » : fournisseur de la liste, fournisseur personnalisé ou point d'accès sans clé. */
function OtherModelForm({
  role,
  customProviders,
  onUse,
  onCancel,
}: {
  role: CloudRole;
  customProviders: CustomProvider[];
  onUse: (model: CustomModel) => void;
  onCancel: () => void;
}) {
  const [provider, setProvider] = useState<string>('openai');
  const [model, setModel] = useState('');
  const [baseUrl, setBaseUrl] = useState('');
  const [vision, setVision] = useState(role === 'vision');
  const [priceIn, setPriceIn] = useState('');
  const [priceOut, setPriceOut] = useState('');
  const slug = provider.startsWith('custom:') ? provider.slice(7) : null;
  const needsUrl = provider === 'openai-compatible' || slug !== null;
  const toPrice = (s: string) => {
    const n = Number(s.replace(',', '.'));
    return s.trim() && Number.isFinite(n) && n >= 0 ? n : null;
  };
  const urlBad = needsUrl && baseUrl.trim() !== '' && !isAllowedBaseUrl(baseUrl);
  const ready = model.trim() !== '' && (!needsUrl || (baseUrl.trim() !== '' && !urlBad));
  const submit = () => {
    if (!ready) return;
    onUse({
      provider: needsUrl ? 'openai-compatible' : provider,
      model: model.trim(),
      ...(needsUrl ? { baseUrl: baseUrl.trim() } : {}),
      ...(slug ? { keySlug: slug } : {}),
      priceInPerM: toPrice(priceIn),
      priceOutPerM: toPrice(priceOut),
      tools: true,
      vision,
    });
  };
  return (
    <form
      className="other-form"
      onSubmit={(e) => {
        e.preventDefault();
        submit();
      }}
    >
      <label className="field">
        <span>{fr.prefs.other.provider}</span>
        <select
          value={provider}
          onChange={(e) => {
            const v = e.target.value;
            setProvider(v);
            const cp = customProviders.find((c) => `custom:${c.slug}` === v);
            if (cp) setBaseUrl(`${cp.origin}/v1`);
          }}
        >
          {OTHER_MODEL_PROVIDERS.map((p) => (
            <option key={p} value={p}>
              {providerLabel(p)}
            </option>
          ))}
          {customProviders.map((c) => (
            <option key={c.slug} value={`custom:${c.slug}`}>
              {fmt(fr.prefs.other.customProviderOption, { slug: c.slug, origin: c.origin })}
            </option>
          ))}
        </select>
      </label>
      <label className="field">
        <span>{fr.prefs.other.model}</span>
        <input type="text" value={model} spellCheck={false} onChange={(e) => setModel(e.target.value)} />
      </label>
      {needsUrl && (
        <label className="field">
          <span>{fr.prefs.other.baseUrl}</span>
          <input type="url" value={baseUrl} spellCheck={false} aria-invalid={urlBad} onChange={(e) => setBaseUrl(e.target.value)} />
        </label>
      )}
      {urlBad && <p className="note note-error">{fr.prefs.other.invalidUrl}</p>}
      <label className="check">
        <input type="checkbox" checked={vision} onChange={(e) => setVision(e.target.checked)} />
        <span>{fr.prefs.other.vision}</span>
      </label>
      <div className="inline-form">
        <label className="field">
          <span>{fr.prefs.other.priceIn}</span>
          <input type="text" inputMode="decimal" value={priceIn} onChange={(e) => setPriceIn(e.target.value)} />
        </label>
        <label className="field">
          <span>{fr.prefs.other.priceOut}</span>
          <input type="text" inputMode="decimal" value={priceOut} onChange={(e) => setPriceOut(e.target.value)} />
        </label>
      </div>
      <div className="actions">
        <button type="button" className="btn" onClick={onCancel}>
          {fr.prefs.cancel}
        </button>
        <button type="submit" className="btn btn-primary" disabled={!ready}>
          {fr.prefs.other.use}
        </button>
      </div>
    </form>
  );
}

function RoleRow({
  role,
  s,
  onChoose,
  onOther,
}: {
  role: CloudRole;
  s: State;
  onChoose: (role: CloudRole, choice: RoleChoice | null) => void;
  onOther: (role: CloudRole, model: CustomModel) => void;
}) {
  const [other, setOther] = useState(false);
  const options = roleOptions(role, s.catalog.entries, s.custom, s.installed);
  const current = s.roles[role];
  const currentKey = current ? optionKey(current) : '';
  const known = options.find((o) => o.key === currentKey);
  const providers = [...new Set(options.map((o) => o.choice.provider))];
  const note = fallbackNote(role, s.roles);
  const slot = s.status?.roles[role];
  return (
    <div className="role-row">
      <label className="role-label" htmlFor={`role-${role}`}>
        {fr.prefs.roles[role]}
      </label>
      <div className="role-body">
        <select
          id={`role-${role}`}
          value={other ? OTHER : currentKey}
          onChange={(e) => {
            const v = e.target.value;
            if (v === OTHER) return setOther(true);
            setOther(false);
            onChoose(role, v ? (options.find((o) => o.key === v)?.choice ?? null) : null);
          }}
        >
          <option value="">{fr.prefs.roles.none}</option>
          {current && !known && <option value={currentKey}>{fmt(fr.prefs.roles.currentOption, { provider: providerLabel(current.provider), model: current.model })}</option>}
          {providers.map((p) => (
            <optgroup key={p} label={providerLabel(p)}>
              {options
                .filter((o) => o.choice.provider === p)
                .map((o) => (
                  <option key={o.key} value={o.key}>
                    {o.label}
                  </option>
                ))}
            </optgroup>
          ))}
          <option value={OTHER}>{fr.prefs.roles.other}</option>
        </select>
        <p className="hint">
          {current
            ? known?.price
              ? fmt(fr.prefs.roles.price, { price: known.price })
              : known?.source === 'local'
                ? providerLabel('local')
                : fr.prefs.roles.priceUnknown
            : note && fr.prefs.roles.fallback[note]}
          {current && slot && !slot.keyPresent && <span className="tag tag-warn">{fr.prefs.keys.absent}</span>}
        </p>
        {other && (
          <OtherModelForm
            role={role}
            customProviders={s.customProviders ?? []}
            onCancel={() => setOther(false)}
            onUse={(m) => {
              setOther(false);
              onOther(role, m);
            }}
          />
        )}
      </div>
    </div>
  );
}

/**
 * Réglages « Modèles » : préréglage, modèle par rôle, clés des seuls fournisseurs choisis,
 * réponses, coût, et en avancé les points d'accès, le modèle local et sa bibliothèque.
 */
export function ModelSettings() {
  const [s, setS] = useState<State | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  const [flash, setFlash] = useState<'saved' | 'failed' | null>(null);
  const [premiumVariant, setPremiumVariant] = useState<'premium' | 'premium_openai'>('premium');

  const reload = useCallback(async () => {
    try {
      const next = await load();
      setS(next);
      setUnavailable(false);
      if (next.preset === 'premium_openai') setPremiumVariant('premium_openai');
    } catch {
      setUnavailable(true);
    }
  }, []);

  useEffect(() => {
    void reload();
    const off = listen<BrainStatus>('brain-status', (e) => {
      if (e.payload.kind === 'ready') void reload();
    });
    return () => void off.then((f) => f());
  }, [reload]);

  useEffect(() => {
    if (!flash) return;
    const t = window.setTimeout(() => setFlash(null), 1800);
    return () => window.clearTimeout(t);
  }, [flash]);

  const save = async (pairs: [string, unknown][]) => {
    try {
      for (const [k, v] of pairs) await setSetting(k, v);
      setFlash('saved');
    } catch {
      setFlash('failed');
    }
    await reload();
  };

  if (!s) return <p className="hint">{unavailable ? fr.prefs.brainUnavailable : fr.prefs.loading}</p>;

  const choosePreset = (id: PresetId | 'custom') => {
    if (id === 'custom') return void save([['models.preset', 'custom']]);
    const roles = rolesForPreset(s.catalog, id);
    if (!roles) return setFlash('failed');
    void save([
      ['models.roles', roles],
      ['models.preset', id],
    ]);
  };
  const chooseRole = (role: CloudRole, choice: RoleChoice | null) =>
    void save([
      ['models.roles', { ...s.roles, [role]: choice }],
      ['models.preset', 'custom'],
    ]);
  const useOther = (role: CloudRole, m: CustomModel) => {
    const choice: RoleChoice = { provider: m.provider, model: m.model, ...(m.baseUrl ? { baseUrl: m.baseUrl } : {}) };
    void save([
      ['models.custom', withCustomModel(s.custom, m)],
      ['models.roles', { ...s.roles, [role]: choice }],
      ['models.preset', 'custom'],
    ]);
  };

  const fields = keyFields(s.roles, s.custom);
  const totals = costTotals(s.usage, localDay(new Date()));
  const presetCard = s.preset === 'premium_openai' ? 'premium' : s.preset;
  const local = s.status?.local;

  return (
    <div className="prefs-page">
      {s.preset === null && <p className="banner">{fr.prefs.welcome}</p>}
      {flash && (
        <p className={flash === 'saved' ? 'flash' : 'flash flash-error'} role="status">
          {flash === 'saved' ? fr.prefs.saved : fr.prefs.saveFailed}
        </p>
      )}

      <section className="group">
        <h3>{fr.prefs.preset.title}</h3>
        <div className="presets" role="radiogroup" aria-label={fr.prefs.preset.title}>
          {(['economique', 'premium', 'local', 'custom'] as const).map((id) => (
            <div
              key={id}
              role="radio"
              tabIndex={0}
              aria-checked={presetCard === id}
              className="preset"
              onClick={() => choosePreset(id === 'premium' ? premiumVariant : id)}
              onKeyDown={(e) => {
                if (e.key === ' ' || e.key === 'Enter') {
                  e.preventDefault();
                  choosePreset(id === 'premium' ? premiumVariant : id);
                }
              }}
            >
              <strong>{fr.prefs.preset[id]}</strong>
              <span className="hint">{fr.prefs.preset[`${id}Hint`]}</span>
              {id === 'premium' && (
                <span className="segmented" onClick={(e) => e.stopPropagation()}>
                  {(['premium', 'premium_openai'] as const).map((v) => (
                    <button
                      key={v}
                      type="button"
                      aria-pressed={premiumVariant === v}
                      onClick={() => {
                        setPremiumVariant(v);
                        choosePreset(v);
                      }}
                    >
                      {v === 'premium' ? fr.prefs.preset.premiumClaude : fr.prefs.preset.premiumOpenai}
                    </button>
                  ))}
                </span>
              )}
            </div>
          ))}
        </div>
      </section>

      <section className="group">
        <h3>{fr.prefs.roles.title}</h3>
        <div className="role-row">
          <label className="role-label" htmlFor="role-local">
            {fr.prefs.roles.local_simple}
          </label>
          <div className="role-body">
            <select
              id="role-local"
              value={s.localModel ?? ''}
              onChange={(e) => void save([['models.local.model', e.target.value || null]])}
            >
              <option value="">{fr.prefs.roles.localAuto}</option>
              {s.installed.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.label}
                </option>
              ))}
            </select>
            <p className="hint">
              {local &&
                fmt(fr.prefs.roles.localSummary, {
                  model: local.modelId ?? fr.prefs.roles.localNone,
                  state: fr.prefs.roles.localState[local.state],
                  residency: fr.prefs.local.residency[local.residency],
                })}
            </p>
            <label className="check">
              <input type="checkbox" checked={s.localEnabled} onChange={(e) => void save([['models.local.enabled', e.target.checked]])} />
              <span>{fr.prefs.roles.localEnabled}</span>
            </label>
          </div>
        </div>
        {CLOUD_ROLES.map((role) => (
          <RoleRow key={role} role={role} s={s} onChoose={chooseRole} onOther={useOther} />
        ))}
      </section>

      <section className="group">
        <h3>{fr.prefs.keys.title}</h3>
        <p className="hint">{fields.length ? fr.prefs.keys.hint : fr.prefs.keys.none}</p>
        {fields.map((f) => (
          <KeyInput
            key={f.kind === 'builtin' ? f.provider : `custom:${f.slug}`}
            field={f}
            present={f.kind === 'builtin' ? s.keys[f.provider] === true : s.customKeys[f.slug] === true}
            onSaved={() => void reload()}
          />
        ))}
      </section>

      <section className="group">
        <h3>{fr.prefs.replies.title}</h3>
        <label className="check">
          <input
            type="checkbox"
            checked={s.replies.text}
            onChange={(e) => {
              const next = setReplyChannel(s.replies, 'text', e.target.checked, VOICE_AVAILABLE);
              if (next !== s.replies) void save([['agent.reply_text', next.text]]);
            }}
          />
          <span>{fr.prefs.replies.text}</span>
        </label>
        <label className="check" aria-disabled={!VOICE_AVAILABLE}>
          <input
            type="checkbox"
            disabled={!VOICE_AVAILABLE}
            checked={VOICE_AVAILABLE && s.replies.voice}
            onChange={(e) => {
              const next = setReplyChannel(s.replies, 'voice', e.target.checked, VOICE_AVAILABLE);
              if (next !== s.replies) void save([['agent.reply_voice', next.voice]]);
            }}
          />
          <span>
            {fr.prefs.replies.voice}
            {!VOICE_AVAILABLE && <span className="muted">{fmt(fr.prefs.replies.voiceSoonNote, { note: fr.prefs.replies.voiceSoon })}</span>}
          </span>
        </label>
        <p className="hint">{fr.prefs.replies.atLeastOne}</p>
      </section>

      <section className="group">
        <h3>{fr.prefs.cost.title}</h3>
        <p>{fmt(fr.prefs.cost.today, { amount: formatUsd(totals.today) })}</p>
        <p>{fmt(fr.prefs.cost.month, { amount: formatUsd(totals.month) })}</p>
        {totals.unknown && <p className="hint">{fr.prefs.cost.unknown}</p>}
        <CapField cap={s.cap} onSave={(v) => void save([['models.daily_cap_usd', v]])} />
      </section>

      <details className="group advanced">
        <summary>{fr.prefs.advanced}</summary>
        <Endpoints s={s} onSaved={() => void reload()} save={save} setFlash={setFlash} />
        <section className="group">
          <h3>{fr.prefs.local.title}</h3>
          {local && (
            <>
              <p>{fmt(fr.prefs.local.detected, { tier: local.detectedTier })}</p>
              <p className="hint">{local.reason}</p>
              <p>{fmt(fr.prefs.local.current, { tier: local.tier })}</p>
              {local.suggestedTier && (
                <p>
                  {fmt(fr.prefs.local.suggested, { tier: local.suggestedTier })}{' '}
                  <button type="button" className="btn" onClick={() => void save([['models.local.tier_override', local.suggestedTier]])}>
                    {fr.prefs.local.useSuggested}
                  </button>
                </p>
              )}
            </>
          )}
          <div className="inline-form">
            <label className="field">
              <span>{fr.prefs.local.tier}</span>
              <select value={s.tierOverride ?? ''} onChange={(e) => void save([['models.local.tier_override', e.target.value || null]])}>
                <option value="">{fr.prefs.local.tierAuto}</option>
                {CHOOSABLE_TIERS.map((t) => (
                  <option key={t} value={t}>
                    {t}
                  </option>
                ))}
              </select>
            </label>
            <label className="field">
              <span>{fr.prefs.local.profile}</span>
              <select value={s.profile} onChange={(e) => void save([['resources.profile', e.target.value]])}>
                {PROFILES.map((p) => (
                  <option key={p} value={p}>
                    {fr.prefs.local.profiles[p]}
                  </option>
                ))}
              </select>
            </label>
          </div>
        </section>
        <LocalLibrary onChanged={() => void reload()} />
      </details>
    </div>
  );
}

function CapField({ cap, onSave }: { cap: number | null; onSave: (v: number | null) => void }) {
  const [text, setText] = useState(cap === null ? '' : String(cap));
  useEffect(() => setText(cap === null ? '' : String(cap)), [cap]);
  const enabled = cap !== null;
  const commit = () => {
    const n = Number(text.replace(',', '.'));
    if (text.trim() && Number.isFinite(n) && n >= 0) onSave(n);
  };
  return (
    <div className="inline-form">
      <label className="check">
        <input type="checkbox" checked={enabled} onChange={(e) => onSave(e.target.checked ? 1 : null)} />
        <span>{fr.prefs.cost.cap}</span>
      </label>
      {enabled && (
        <input
          type="text"
          inputMode="decimal"
          className="short"
          aria-label={fr.prefs.cost.cap}
          value={text}
          onChange={(e) => setText(e.target.value)}
          onBlur={commit}
          onKeyDown={(e) => e.key === 'Enter' && commit()}
        />
      )}
      {enabled && <span className="muted">{fmt(fr.prefs.cost.capUnit, { hint: fr.prefs.cost.capHint })}</span>}
    </div>
  );
}

function Endpoints({
  s,
  onSaved,
  save,
  setFlash,
}: {
  s: State;
  onSaved: () => void;
  save: (pairs: [string, unknown][]) => Promise<void>;
  setFlash: (f: 'saved' | 'failed') => void;
}) {
  const [ollama, setOllama] = useState(s.ollamaUrl);
  const ollamaBad = ollama.trim() !== '' && !isAllowedOllamaUrl(ollama);
  const [dashscope, setDashscope] = useState('');
  const [slug, setSlug] = useState('');
  const [url, setUrl] = useState('');
  const urlBad = url.trim() !== '' && !isAllowedBaseUrl(url);
  const run = async (cmd: string, args: Record<string, unknown>) => {
    try {
      await invoke(cmd, args);
      setFlash('saved');
    } catch {
      setFlash('failed');
    }
    onSaved();
  };
  const providers = s.customProviders ?? [];
  return (
    <>
      <section className="group">
        <form
          className="inline-form"
          onSubmit={(e) => {
            e.preventDefault();
            if (!ollamaBad) void save([['models.ollama.base_url', ollama.trim() || null]]);
          }}
        >
          <label className="field grow">
            <span>{fr.prefs.endpoints.ollama}</span>
            <input type="url" value={ollama} placeholder={fr.prefs.endpoints.ollamaHint} spellCheck={false} aria-invalid={ollamaBad} onChange={(e) => setOllama(e.target.value)} />
          </label>
          <button type="submit" className="btn" disabled={ollamaBad}>
            {fr.prefs.save}
          </button>
        </form>
        {ollamaBad && <p className="note note-error">{fr.prefs.endpoints.ollamaInvalid}</p>}
        <form
          className="inline-form"
          onSubmit={(e) => {
            e.preventDefault();
            if (dashscope.trim()) void run('dashscope_endpoint_set', { url: dashscope.trim() });
          }}
        >
          <label className="field grow">
            <span>{fr.prefs.endpoints.dashscope}</span>
            <input type="url" value={dashscope} placeholder={s.dashscopeOrigin ?? ''} spellCheck={false} onChange={(e) => setDashscope(e.target.value)} />
          </label>
          <button type="submit" className="btn" disabled={!dashscope.trim()}>
            {fr.prefs.save}
          </button>
        </form>
        {s.dashscopeOrigin && <p className="hint">{fmt(fr.prefs.endpoints.dashscopeCurrent, { origin: s.dashscopeOrigin })}</p>}
      </section>

      <section className="group">
        <h3>{fr.prefs.customProviders.title}</h3>
        <p className="hint">{fr.prefs.customProviders.hint}</p>
        {providers.length === 0 && <p className="hint">{fr.prefs.customProviders.empty}</p>}
        {providers.map((p) => (
          <div key={p.slug}>
            <div className="list-row">
              <div className="list-main">
                <span>{p.slug}</span>
                <span className="muted">{p.origin}</span>
              </div>
              <button
                type="button"
                className="btn btn-danger"
                onClick={() => void run('custom_providers_set', { entries: providers.filter((q) => q.slug !== p.slug) })}
              >
                {fr.prefs.remove}
              </button>
            </div>
            <KeyInput field={{ kind: 'custom', slug: p.slug }} present={s.customKeys[p.slug] === true} onSaved={onSaved} />
          </div>
        ))}
        <form
          className="inline-form"
          onSubmit={(e) => {
            e.preventDefault();
            if (!slug.trim() || !url.trim() || urlBad) return;
            void run('custom_providers_set', { entries: [...providers, { slug: slug.trim(), origin: url.trim() }] });
            setSlug('');
            setUrl('');
          }}
        >
          <label className="field">
            <span>{fr.prefs.customProviders.slug}</span>
            <input type="text" value={slug} pattern="[a-z0-9\-]{1,32}" spellCheck={false} onChange={(e) => setSlug(e.target.value)} />
          </label>
          <label className="field grow">
            <span>{fr.prefs.customProviders.url}</span>
            <input type="url" value={url} spellCheck={false} aria-invalid={urlBad} onChange={(e) => setUrl(e.target.value)} />
          </label>
          <button type="submit" className="btn" disabled={!slug.trim() || !url.trim() || urlBad}>
            {fr.prefs.add}
          </button>
        </form>
        {urlBad && <p className="note note-error">{fr.prefs.other.invalidUrl}</p>}
      </section>
    </>
  );
}
