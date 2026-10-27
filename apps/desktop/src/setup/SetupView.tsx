import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { VOICE_PACK_DOWNLOAD_ID, localDownloadProgressSchema, type BrainStatus, type PresetId, type VoicePackStatus } from '@ifa/protocol';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { readPermissions, type PermissionStatus } from '../screen/screenStore';
import { Button } from '../ui/Button';
import { BrandMark } from '../ui/BrandMark';
import { DuMarks } from '../ui/DuMarks';
import { canSkip, duFilled, nextStep, permissionCards, prevStep, readVoiceSkipped, resumeStep, SETUP_STEPS, skipStep, VOICE_SKIPPED_KEY, type SetupCtx, type SetupStep } from './flow';
import type { Nav } from './StepFrame';
import { Models } from './steps/Models';
import { Done } from './steps/Done';
import { Look } from './steps/Look';
import { Name } from './steps/Name';
import { Permissions } from './steps/Permissions';
import { Speech } from './steps/Speech';
import { States } from './steps/States';
import { Triggers } from './steps/Triggers';
import { Voice } from './steps/Voice';
import { WakeTest } from './steps/WakeTest';
import { Welcome } from './steps/Welcome';
import './setup.css';

const t = fr.setup;

/** Reply of `voice_status` (the fields the assistant reads). */
interface VoiceStatus {
  enrolled: boolean;
  reason?: string;
  mic: 'notDetermined' | 'restricted' | 'denied' | 'authorized';
}

interface Facts {
  preset: PresetId | 'custom' | null;
  /** A re-opened assistant (from the settings): an existing voiceprint is replaced only from the settings. */
  completed: boolean;
  voiceSkipped: boolean;
  voice: VoiceStatus | null;
  pack: VoicePackStatus | null;
  perms: PermissionStatus | null;
}

/** Same default as the core (`DEFAULT_TEXT_SHORTCUT` in `agent.rs`). */
const DEFAULT_TEXT_SHORTCUT = 'CommandOrControl+Shift+Space';

const isPreset = (v: unknown): v is PresetId | 'custom' => typeof v === 'string' && v.length > 0;
const settled = <T,>(r: PromiseSettledResult<T>): T | null => (r.status === 'fulfilled' ? r.value : null);

/** Status reads only: nothing here can show a macOS prompt. */
async function readFacts(): Promise<Omit<Facts, 'preset' | 'voiceSkipped' | 'completed'>> {
  const [voice, pack, perms] = await Promise.allSettled([
    invoke<VoiceStatus>('voice_status'),
    invoke<VoicePackStatus>('voice_pack_status'),
    readPermissions(invoke),
  ]);
  return { voice: settled(voice), pack: settled(pack), perms: settled(perms) };
}

function ctxOf(f: Facts): SetupCtx {
  return {
    voiceSkipped: f.voiceSkipped,
    enrolled: f.voice?.enrolled === true,
    voicePackReady: f.pack?.missingBytes === 0,
    preset: f.preset,
    permissions: {
      microphone: f.voice?.mic === 'authorized' ? 'granted' : 'denied',
      accessibility: f.perms?.accessibility ?? 'denied',
      screenRecording: f.perms?.screenRecording ?? 'denied',
    },
  };
}

/** The setup assistant window: one decision per screen, saved at every step change. */
export function SetupView() {
  const [step, setStep] = useState<SetupStep | null>(null);
  const [facts, setFacts] = useState<Facts | null>(null);
  const [shortcut, setShortcut] = useState(DEFAULT_TEXT_SHORTCUT);
  // Voice pack download progress (0..1) while it runs.
  const [packPct, setPackPct] = useState<number | null>(null);
  const [packError, setPackError] = useState<string | null>(null);
  // After a few failed reads, the waiting screen offers « Réessayer ».
  const [slow, setSlow] = useState(false);
  const attempts = useRef(0);

  const start = useCallback(async () => {
    try {
      const [state, preset] = await Promise.all([
        invoke<{ step: unknown; completed: boolean; voiceSkipped?: unknown }>('setup_state'),
        invoke<unknown>('settings_get', { key: 'models.preset' }),
      ]);
      const f: Facts = { preset: isPreset(preset) ? preset : null, completed: state.completed === true, voiceSkipped: readVoiceSkipped(state.voiceSkipped), ...(await readFacts()) };
      setFacts(f);
      dropStaleProgress(f.pack);
      void invoke<unknown>('settings_get', { key: 'agent.text_shortcut' })
        .then((v) => typeof v === 'string' && setShortcut(v))
        .catch(() => undefined);
      // « Revoir l'assistant » after « Commencer »: the saved step is still 'done', whose only
      // button closes the window; a completed assistant opens at the start again.
      const saved = f.completed && state.step === 'done' ? 'welcome' : state.step;
      setStep((s) => s ?? resumeStep(saved, ctxOf(f)));
      attempts.current = 0;
      setSlow(false);
    } catch {
      // The brain is not ready yet: `brain-status`, focus, or a short back-off brings us back.
      attempts.current += 1;
      if (attempts.current <= 3) window.setTimeout(() => void start(), 1000 * attempts.current);
      else setSlow(true);
    }
  }, []);

  // A brain that restarted mid-download never ends its progress: a status saying nothing runs clears it, so
  // « Télécharger » / « Réessayer » come back (the kept partial resumes).
  const dropStaleProgress = (pack: VoicePackStatus | null) => {
    if (pack && !pack.downloading) setPackPct(null);
  };

  const refresh = useCallback(() => {
    void readFacts().then((r) => {
      setFacts((f) => (f ? { ...f, ...r } : f));
      dropStaleProgress(r.pack);
    });
  }, []);

  useEffect(() => {
    void start();
    const offBrain = listen<BrainStatus>('brain-status', (e) => {
      if (e.payload.kind !== 'ready') return;
      // A new brain runs no download.
      setPackPct(null);
      void start();
    });
    const offProgress = listen<unknown>('models-local-progress', (e) => {
      const parsed = localDownloadProgressSchema.safeParse(e.payload);
      if (!parsed.success || parsed.data.id !== VOICE_PACK_DOWNLOAD_ID) return;
      const p = parsed.data;
      if (p.state === 'downloading' || p.state === 'verifying') {
        setPackPct(p.totalBytes ? p.receivedBytes / p.totalBytes : null);
        return;
      }
      setPackPct(null);
      setPackError(p.state === 'error' ? (p.error ?? 'other') : null);
      refresh();
    });
    // Permissions granted in System Settings show when the owner comes back (never polled).
    const onFocus = () => (loaded.current ? refresh() : void start());
    window.addEventListener('focus', onFocus);
    return () => {
      void offBrain.then((f) => f());
      void offProgress.then((f) => f());
      window.removeEventListener('focus', onFocus);
    };
  }, [start, refresh]);

  const ctx = useMemo(() => (facts ? ctxOf(facts) : null), [facts]);
  const loaded = useRef(false);
  loaded.current = facts !== null;

  if (!step || !facts || !ctx) {
    return (
      <main className="setup">
        <header className="setup-header" data-tauri-drag-region />
        <p className="setup-wait" role="status">
          {slow ? t.loadingSlow : t.loading}{' '}
          {slow && (
            <Button
              variant="secondary"
              onClick={() => {
                attempts.current = 0;
                setSlow(false);
                void start();
              }}
            >
              {t.retry}
            </Button>
          )}
        </p>
      </main>
    );
  }

  const go = (to: SetupStep) => {
    setStep(to);
    void invoke('setup_set', { key: 'setup.step', value: to }).catch(() => undefined);
  };
  const next = (c: SetupCtx = ctx) => go(nextStep(step, c));
  const setVoiceSkipped = (voiceSkipped: boolean) => {
    setFacts((f) => (f ? { ...f, voiceSkipped } : f));
    void invoke('setup_set', { key: VOICE_SKIPPED_KEY, value: voiceSkipped }).catch(() => undefined);
  };
  const skip = () => {
    if (step !== 'voice') return go(skipStep(step, ctx));
    setVoiceSkipped(true);
    go(skipStep(step, { ...ctx, voiceSkipped: true }));
  };
  const nav: Nav = {
    back: step === 'welcome' ? null : () => go(prevStep(step, ctx)),
    skip: canSkip(step) ? skip : null,
  };
  const index = SETUP_STEPS.indexOf(step);

  return (
    <main className="setup">
      <header className="setup-header" data-tauri-drag-region>
        <BrandMark size="header" />
        <DuMarks filled={duFilled(index, SETUP_STEPS.length)} label={fmt(t.progress, { n: index + 1, total: SETUP_STEPS.length })} />
      </header>
      <div className="setup-screen" key={step} data-step={step}>
        {step === 'welcome' && <Welcome nav={nav} onNext={() => next()} />}
        {step === 'name' && <Name nav={nav} onNext={() => next()} />}
        {step === 'look' && <Look nav={nav} onNext={() => next()} />}
        {step === 'states' && <States nav={nav} onNext={() => next()} />}
        {step === 'models' && (
          <Models
            nav={nav}
            onNext={() => next()}
            preset={facts.preset}
            voiceSkipped={facts.voiceSkipped}
            onPreset={(preset) => setFacts((f) => (f ? { ...f, preset } : f))}
          />
        )}
        {step === 'speech' && <Speech nav={nav} onNext={() => next()} />}
        {step === 'voice' && (
          <Voice
            nav={nav}
            onNext={() => next()}
            pack={facts.pack}
            pct={packPct}
            packError={packError}
            onRetry={refresh}
            enrolled={ctx.enrolled}
            // Re-opened assistant over an existing (or unreadable) voiceprint: replaced from the settings only.
            enrollHere={!facts.completed || (!ctx.enrolled && facts.voice?.reason !== 'profileUnreadable')}
            onEnrolled={() => {
              if (facts.voiceSkipped) setVoiceSkipped(false);
              refresh();
            }}
          />
        )}
        {step === 'triggers' && <Triggers nav={nav} onNext={() => next()} shortcut={shortcut} enrolled={ctx.enrolled} />}
        {step === 'permissions' && (
          <Permissions
            nav={nav}
            onNext={() => next()}
            cards={permissionCards(ctx)}
            states={ctx.permissions}
            micAsked={facts.voice?.mic !== 'notDetermined'}
            onVoice={() => go('voice')}
            onChanged={refresh}
          />
        )}
        {step === 'wake' && <WakeTest nav={nav} onNext={() => next()} onVoice={() => go('voice')} shortcut={shortcut} />}
        {step === 'done' && <Done nav={nav} ctx={ctx} shortcut={shortcut} />}
      </div>
    </main>
  );
}
