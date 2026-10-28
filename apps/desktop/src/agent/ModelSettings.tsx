import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { TIER_IDS, modelsStatusSchema, type BrainStatus, type ModelsStatus, type PresetId } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { SettingsGroup } from '../ui/Group';
import { fmt, formatUsd } from '../i18n/format';
import { Button } from '../ui/Button';
import { notifySave } from '../ui/SaveToast';
import { LocalLibrary, type LibraryInfo } from './LocalLibrary';
import { OpenRouterPicker } from './OpenRouterPicker';
import { PresetPicker } from './PresetPicker';
import {
  CLOUD_ROLES,
  OTHER_MODEL_PROVIDERS,
  costTotals,
  customFromOpenRouter,
  defaultOtherProvider,
  fallbackNote,
  formatPricePerM,
  isAllowedBaseUrl,
  isAllowedOllamaUrl,
  keyBlock,
  localDay,
  looksLikeOpenRouterId,
  missingKey,
  optionKey,
  parseCatalog,
  parseOpenRouterModels,
  rerouteToOpenRouter,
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
  type OpenRouterModel,
  type ReplyChannels,
  type RoleChoice,
  type RolesConfig,
  type UsageRow,
} from './modelSettingsLogic';

/** Paliers proposés (CUDA et Vulkan réservés à l'étape 11). */
const CHOOSABLE_TIERS = TIER_IDS.filter((t) => !t.startsWith('cuda') && !t.startsWith('vulkan'));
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
  installed: { id: string; label: string }[];
}

const providerLabel = (id: string): string => (fr.providers as Record<string, string>)[id] ?? id;
const getSetting = (key: string) => invoke<unknown>('settings_get', { key });
const setSetting = (key: string, value: unknown) => invoke('settings_set', { key, value });

async function load(): Promise<State> {
  const [catalog, status, roles, preset, custom, keys, cps, cpKeys, ollama, dashscope, text, voice, cap, usage, localModel, localEnabled, tier, library] =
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
    installed: lib ? lib.models.filter((m) => m.installed).map((m) => ({ id: m.id, label: m.label })) : [],
  };
}

/** Key field: the value stays in the input (never in React state) and goes to the core.
 * `removable: false` hides « Retirer » (the setup window cannot delete keys). */
export function KeyInput({
  field,
  present,
  onSaved,
  removable = true,
}: {
  field: KeyField;
  present: boolean;
  onSaved: () => void;
  removable?: boolean;
}) {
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
      {present && removable && (
        <Button variant="destructive" onClick={() => void remove()} title={fr.prefs.keys.delete}>
          {fr.prefs.remove}
        </Button>
      )}
      {error && <span className="note-error">{fr.prefs.saveFailed}</span>}
    </form>
  );
}

/** « Autre modèle » : fournisseur de la liste, fournisseur personnalisé ou point d'accès sans clé. */
function OtherModelForm({
  role,
  customProviders,
  keys,
  onUse,
  onCancel,
}: {
  role: CloudRole;
  customProviders: CustomProvider[];
  keys: Record<string, boolean>;
  onUse: (model: CustomModel) => void;
  onCancel: () => void;
}) {
  const [provider, setProvider] = useState<string>(() => defaultOtherProvider(keys));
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
      {looksLikeOpenRouterId(provider, model) && (
        <p className="note">
          {fr.prefs.other.looksOpenRouter}{' '}
          <Button variant="plain" size="small" onClick={() => setProvider('openrouter')}>
            {fr.prefs.other.useOpenRouter}
          </Button>
        </p>
      )}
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
  openRouter,
  openRouterFailed,
  onRetry,
  onChoose,
  onOther,
}: {
  role: CloudRole;
  s: State;
  /** OpenRouter's list once its key is saved (`[]` while it loads), else `null`. */
  openRouter: OpenRouterModel[] | null;
  openRouterFailed: boolean;
  onRetry: () => void;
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
  const missing = missingKey(current, s.keys, s.customKeys, s.custom);
  // A model typed before its OpenRouter entry existed: its price is in OpenRouter's list.
  const listed = current?.provider === 'openrouter' ? openRouter?.find((m) => m.id === current.model) : undefined;
  const price = known?.price ?? (listed ? formatPricePerM(listed.priceInPerM, listed.priceOutPerM) : null);
  const misrouted = current !== null && looksLikeOpenRouterId(current.provider, current.model);
  const reroute = misrouted ? rerouteToOpenRouter(current, s.custom, openRouter) : null;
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
            ? price
              ? fmt(fr.prefs.roles.price, { price })
              : known?.source === 'local'
                ? providerLabel('local')
                : fr.prefs.roles.priceUnknown
            : note && fr.prefs.roles.fallback[note]}
        </p>
        {missing && (
          <p className="note role-warn" role="status">
            <span className="tag tag-warn">{fr.prefs.keys.absent}</span>{' '}
            {missing.kind === 'builtin' && missing.provider === 'openrouter'
              ? fr.prefs.keys.addOpenRouter
              : missing.kind === 'builtin'
                ? fmt(fr.prefs.keys.addOther, { name: providerLabel(missing.provider) })
                : fmt(fr.prefs.keys.addCustom, { name: missing.slug })}
          </p>
        )}
        {misrouted && (
          <p className="note role-warn">
            {fr.prefs.other.looksOpenRouter}{' '}
            <Button
              variant="plain"
              size="small"
              // Disabled until OpenRouter's list says whether the model reads images.
              disabled={!reroute}
              onClick={() => {
                if (!reroute) return;
                if ('entry' in reroute) onOther(role, reroute.entry);
                else onChoose(role, reroute.choice);
              }}
            >
              {fr.prefs.other.useOpenRouter}
            </Button>
          </p>
        )}
        {openRouter && (
          <OpenRouterPicker
            role={role}
            models={openRouter}
            // The select above shows the value and the save toast confirms: the list only checks it.
            value={listed ?? null}
            showValue={false}
            failed={openRouterFailed}
            onRetry={onRetry}
            label={fmt(fr.prefs.openrouter.pickerLabel, { role: fr.prefs.roles[role] })}
            onPick={(m) => {
              setOther(false);
              onOther(role, customFromOpenRouter(m));
            }}
          />
        )}
        {other && (
          <OtherModelForm
            role={role}
            keys={s.keys}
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
  const [premiumVariant, setPremiumVariant] = useState<'premium' | 'premium_openai'>('premium');
  const [openRouter, setOpenRouter] = useState<OpenRouterModel[] | null>(null);
  const [openRouterFailed, setOpenRouterFailed] = useState(false);
  const hasOpenRouterKey = s?.keys.openrouter === true;
  // Latest loaded state, and role writes one after another: two quick picks never write from the
  // same stale lists (the second would drop the first).
  const latest = useRef<State | null>(null);
  const writes = useRef<Promise<void>>(Promise.resolve());

  const reload = useCallback(async () => {
    try {
      const next = await load();
      latest.current = next;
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

  // OpenRouter's list (public, no key sent) is asked for only once its key is saved.
  const loadOpenRouter = useCallback(() => {
    setOpenRouterFailed(false);
    invoke<unknown>('models_openrouter_catalog')
      .then((v) => setOpenRouter(parseOpenRouterModels(v)))
      .catch(() => setOpenRouterFailed(true));
  }, []);
  useEffect(() => {
    if (hasOpenRouterKey && openRouter === null) loadOpenRouter();
  }, [hasOpenRouterKey, openRouter, loadOpenRouter]);

  const save = async (pairs: [string, unknown][]) => {
    try {
      for (const [k, v] of pairs) await setSetting(k, v);
      notifySave('saved');
    } catch {
      notifySave('failed');
    }
    await reload();
  };

  if (!s) return <p className="hint">{unavailable ? fr.prefs.brainUnavailable : fr.prefs.loading}</p>;

  const choosePreset = (id: PresetId | 'custom') => {
    if (id === 'custom') return void save([['models.preset', 'custom']]);
    const roles = rolesForPreset(s.catalog, id);
    if (!roles) return notifySave('failed');
    void save([
      ['models.roles', roles],
      ['models.preset', id],
    ]);
  };
  const queued = (write: (now: State) => [string, unknown][]) => {
    writes.current = writes.current.then(() => save(write(latest.current ?? s)));
  };
  const chooseRole = (role: CloudRole, choice: RoleChoice | null) =>
    queued((now) => [
      ['models.roles', { ...now.roles, [role]: choice }],
      ['models.preset', 'custom'],
    ]);
  const useOther = (role: CloudRole, m: CustomModel) => {
    const choice: RoleChoice = { provider: m.provider, model: m.model, ...(m.baseUrl ? { baseUrl: m.baseUrl } : {}) };
    queued((now) => [
      ['models.custom', withCustomModel(now.custom, m)],
      ['models.roles', { ...now.roles, [role]: choice }],
      ['models.preset', 'custom'],
    ]);
  };

  const keysView = keyBlock(s.roles);
  const keyRow = (f: KeyField) => (
    <KeyInput
      key={f.kind === 'builtin' ? f.provider : `custom:${f.slug}`}
      field={f}
      present={f.kind === 'builtin' ? s.keys[f.provider] === true : s.customKeys[f.slug] === true}
      onSaved={() => void reload()}
    />
  );
  const totals = costTotals(s.usage, localDay(new Date()));
  const presetCard = s.preset === 'premium_openai' ? 'premium' : s.preset;
  const local = s.status?.local;

  return (
    <div className="prefs-page">
      {s.preset === null && <p className="banner">{fr.prefs.welcome}</p>}

      <SettingsGroup id="models.preset" title={fr.prefs.preset.title}>
        <PresetPicker
          label={fr.prefs.preset.title}
          selected={presetCard}
          onSelect={(id) => choosePreset(id === 'premium' ? premiumVariant : (id as PresetId | 'custom'))}
          cards={(['openrouter', 'economique', 'premium', 'local', 'custom'] as const).map((id) => ({
            id,
            title: fr.prefs.preset[id],
            hint: fr.prefs.preset[`${id}Hint`],
            extra:
              id === 'premium' ? (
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
              ) : undefined,
          }))}
        />
      </SettingsGroup>

      <SettingsGroup id="models.keys" title={fr.prefs.keys.title}>
        <p className="hint">{fr.prefs.keys.hint}</p>
        {keyRow({ kind: 'builtin', provider: 'openrouter' })}
        <details className="key-others" open={keysView.othersOpen}>
          <summary>{fr.prefs.keys.others}</summary>
          {keysView.others.map((p) => keyRow({ kind: 'builtin', provider: p }))}
        </details>
      </SettingsGroup>

      <SettingsGroup id="models.roles" title={fr.prefs.roles.title}>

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
          <RoleRow key={role} role={role} s={s} openRouter={hasOpenRouterKey ? (openRouter ?? []) : null}
            openRouterFailed={openRouterFailed}
            onRetry={loadOpenRouter}
            onChoose={chooseRole} onOther={useOther} />
        ))}
      </SettingsGroup>

      <SettingsGroup id="models.replies" title={fr.prefs.replies.title}>
        <label className="check">
          <input
            type="checkbox"
            checked={s.replies.text}
            onChange={(e) => {
              const next = setReplyChannel(s.replies, 'text', e.target.checked);
              if (next !== s.replies) void save([['agent.reply_text', next.text]]);
            }}
          />
          <span>{fr.prefs.replies.text}</span>
        </label>
        <label className="check">
          <input
            type="checkbox"
            checked={s.replies.voice}
            onChange={(e) => {
              const next = setReplyChannel(s.replies, 'voice', e.target.checked);
              if (next !== s.replies) void save([['agent.reply_voice', next.voice]]);
            }}
          />
          <span>{fr.prefs.replies.voice}</span>
        </label>
        <p className="hint">{fr.prefs.replies.atLeastOne}</p>
      </SettingsGroup>

      <SettingsGroup id="models.cost" title={fr.prefs.cost.title}>
        <p>{fmt(fr.prefs.cost.today, { amount: formatUsd(totals.today) })}</p>
        <p>{fmt(fr.prefs.cost.month, { amount: formatUsd(totals.month) })}</p>
        {totals.unknown && <p className="hint">{fr.prefs.cost.unknown}</p>}
        <CapField cap={s.cap} onSave={(v) => void save([['models.daily_cap_usd', v]])} />
      </SettingsGroup>

      <details className="group advanced">
        <summary>{fr.prefs.advanced}</summary>
        <Endpoints s={s} onSaved={() => void reload()} save={save} />
        <SettingsGroup id="models.local" title={fr.prefs.local.title}>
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
          </div>
        </SettingsGroup>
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
}: {
  s: State;
  onSaved: () => void;
  save: (pairs: [string, unknown][]) => Promise<void>;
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
      notifySave('saved');
    } catch {
      notifySave('failed');
    }
    onSaved();
  };
  const providers = s.customProviders ?? [];
  return (
    <>
      <SettingsGroup id="models.endpoints">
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
      </SettingsGroup>

      <SettingsGroup id="models.custom_providers" title={fr.prefs.customProviders.title}>
        <p className="hint">{fr.prefs.customProviders.hint}</p>
        {providers.length === 0 && <p className="hint">{fr.prefs.customProviders.empty}</p>}
        {providers.map((p) => (
          <div key={p.slug}>
            <div className="list-row">
              <div className="list-main">
                <span>{p.slug}</span>
                <span className="muted">{p.origin}</span>
              </div>
              <Button
                variant="destructive"
                onClick={() => void run('custom_providers_set', { entries: providers.filter((q) => q.slug !== p.slug) })}
              >
                {fr.prefs.remove}
              </Button>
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
      </SettingsGroup>
    </>
  );
}
