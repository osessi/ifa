import { useEffect, useRef, useState, type ReactNode } from 'react';
import { emit } from '@tauri-apps/api/event';
import { clearMocks, mockIPC, mockWindows } from '@tauri-apps/api/mocks';
import fr from '../i18n/fr.json';
import { ConfirmBox } from '../agent/Bubble';
import { AskInput } from '../agent/AskInput';
import { BandView } from '../band/Band';
import { INITIAL_BAND, next as bandNext, type BandEvent, type BandKind } from '../band/fsm';
import { bandSize, type NotchSize } from '../band/layout';
import { Alerts } from '../daily/Alerts';
import { Panel } from '../daily/Panel';
import { MeetingsView } from '../meetings/MeetingsView';
import { MemoryView } from '../memory/MemoryView';
import { GraphSample } from './GraphSample';
import { DropLayer, type Gift } from '../orb/DropLayer';
import type { DropPhase } from '../orb/dropLook';
import { Orb, createOrbInput } from '../orb/Orb';
import { EYES, type EyeStyle, type RestPref } from '../orb/look';
import type { OrbState } from '../orb/orbState';
import { SettingsShell } from '../settings/SettingsShell';
import { SETUP_STEPS, type SetupStep } from '../setup/flow';
import { SetupView } from '../setup/SetupView';
import { ACCENTS, applyA11y, applyAccent, applyTheme, type A11yPrefs, type AccentPref, type ThemePref } from '../theme/theme';
import { Badge } from '../ui/Badge';
import { Button } from '../ui/Button';
import { ConfirmDialog } from '../ui/ConfirmDialog';
import { DuMarks } from '../ui/DuMarks';
import { Field } from '../ui/Field';
import { SettingRow, SettingsGroup } from '../ui/Group';
import { Icon, type IconName } from '../ui/Icon';
import { Kbd } from '../ui/Kbd';
import { PlainText } from '../ui/PlainText';
import { ProgressRing } from '../ui/ProgressRing';
import { Segmented } from '../ui/Segmented';
import { Switch } from '../ui/Switch';
import { BrandMark } from '../ui/BrandMark';
import { Wordmark } from '../ui/Wordmark';
import { Enroll } from '../voice/Enroll';
import { ZoneEditorView, type ZoneState } from '../zone/ZoneEditor';
import { ZoneSelection } from '../zone/ZoneOverlay';
import { LONG, answers, fakeAnswer, now, settingsValues } from './fixtures';
import { ModelSettings } from '../agent/ModelSettings';
import { OwnerReview } from './OwnerReview';
import { DemoTour } from '../demo/DemoTour';
import './gallery.css';

// The gallery never talks to the core: every command answers from the fixtures, events stay in this page.
// shortcut: own event relay, the mocks' `unlisten` misses its listener (`eventId`) in @tauri-apps/api 2.12.
type EventArgs = { event: string; handler: number; eventId: number; payload: unknown };
const listeners = new Map<string, Set<number>>();
clearMocks();
mockWindows('gallery');
mockIPC((cmd, args) => {
  const a = args as EventArgs;
  if (cmd === 'plugin:event|listen') {
    (listeners.get(a.event) ?? listeners.set(a.event, new Set()).get(a.event)!).add(a.handler);
    return a.handler;
  }
  if (cmd === 'plugin:event|unlisten') return void listeners.get(a.event)?.delete(a.eventId);
  if (cmd === 'plugin:event|emit') {
    const run = (window as unknown as { __TAURI_INTERNALS__: { runCallback: (id: number, data: unknown) => void } }).__TAURI_INTERNALS__.runCallback;
    for (const id of listeners.get(a.event) ?? []) run(id, { event: a.event, id, payload: a.payload });
    return null;
  }
  return fakeAnswer(cmd, args as { params?: { kind?: string }; key?: string });
});

const STATES: readonly OrbState[] = ['sleeping', 'listening', 'thinking', 'consulting', 'acting', 'confirming', 'speaking', 'error', 'offline'];
const ICON_NAMES: readonly IconName[] = [
  'settings', 'mic', 'cpu', 'bell', 'brain', 'zap', 'monitor', 'shield', 'puzzle', 'info', 'search', 'check', 'x',
  'chevron-right', 'download', 'fingerprint', 'sun', 'moon', 'lock', 'cloud', 'hand', 'eye-off', 'pointer', 'laptop', 'ban', 'waypoints',
];
type Page = { label: string; size: readonly [number, number] | null };
/** What the core would report as the macOS accent (« Couleur de macOS »), to review it here. */
const MAC_SAMPLES = { blue: [0, 122, 255], graphite: [140, 140, 140], pink: [247, 79, 158], yellow: [255, 198, 0] } as const;
// Window sizes of tauri.conf.json; every frame can be resized from its corner (to check the minimum widths).
const PAGES: Record<string, Page> = {
  components: { label: 'Composants', size: null },
  orb: { label: 'Orbe', size: null },
  band: { label: 'Bande (haut de l’écran)', size: null },
  drop: { label: 'Orbe · fichier donné', size: null },
  owner: { label: 'Retours visuels (couronne, menu, toast…)', size: null },
  zone: { label: 'Capture de zone · sélection', size: null },
  demo: { label: 'Démo guidée', size: null },
  'zone-editor': { label: 'Capture de zone · éditeur', size: [720, 560] },
  ...Object.fromEntries(SETUP_STEPS.map((s): [string, Page] => [`setup:${s}`, { label: `Assistant · ${s}`, size: [720, 640] }])),
  settings: { label: fr.prefs.title, size: [800, 620] },
  // Réglages › Modèles alone: without any key, then with the OpenRouter key (narrow frame: nothing may overflow).
  'models:nokey': { label: 'Modèles · aucune clé', size: [640, 760] },
  'models:openrouter': { label: 'Modèles · clé OpenRouter', size: [640, 900] },
  'models:narrow': { label: 'Modèles · fenêtre étroite', size: [440, 900] },
  bubble: { label: 'Bulle · confirmation', size: [320, 240] },
  ask: { label: 'Demander', size: [360, 52] },
  panel: { label: 'Panneau', size: [360, 560] },
  alerts: { label: 'Alertes', size: [320, 200] },
  memory: { label: fr.memory.window, size: [960, 640] },
  // The memory graph's three views (C default, A « Aperçu des données », B a node's fan), young and full.
  ...Object.fromEntries(
    (['constellation', 'ring', 'fan'] as const).flatMap((v) =>
      (['few', 'many'] as const).map((n): [string, Page] => [`graph:${v}:${n}`, { label: `Graphe · ${{ constellation: 'C constellation', ring: 'A anneau', fan: 'B faisceau' }[v]} · ${n === 'few' ? 'peu' : 'beaucoup'} de données`, size: [1280, 800] }]),
    ),
  ),
  meetings: { label: fr.meetings.window, size: [880, 640] },
  enroll: { label: fr.voice.windows.enroll, size: [560, 560] },
};

/** Dev gallery (`?view=gallery`): every house component, orb state, setup step and window, with the appearance controls. */
export function Gallery() {
  const [page, setPage] = useState('components');
  const [theme, setTheme] = useState<ThemePref>('system');
  const [accent, setAccent] = useState<AccentPref>('indigo');
  const [eyes, setEyes] = useState<EyeStyle>('soft');
  const [rest, setRest] = useState<RestPref>('breathe');
  const [a11y, setA11y] = useState<A11yPrefs>({ reduceMotion: false, increaseContrast: false, reduceTransparency: false, accent: MAC_SAMPLES.blue });
  const [macAccent, setMacAccent] = useState<keyof typeof MAC_SAMPLES>('blue');

  useEffect(() => void applyTheme(theme), [theme]);
  useEffect(() => void applyAccent(accent), [accent]);
  useEffect(() => {
    applyA11y(a11y);
    // Components that animate in code (the orb, the graph) follow the core's event.
    answers.a11y_prefs = a11y;
    void emit('a11y-prefs', a11y);
  }, [a11y]);
  const flag = (key: 'reduceMotion' | 'increaseContrast' | 'reduceTransparency', label: string) => (
    <Switch label={label} checked={a11y[key]} onChange={(on) => setA11y((p) => ({ ...p, [key]: on }))} />
  );
  const g = fr.settings.general;
  const current = PAGES[page]!;

  return (
    <div className="gallery">
      <header className="gallery-bar">
        <select aria-label="Page" value={page} onChange={(e) => setPage(e.target.value)}>
          {Object.entries(PAGES).map(([id, p]) => (
            <option key={id} value={id}>
              {p.label}
            </option>
          ))}
        </select>
        <Segmented label={g.theme} value={theme} onChange={setTheme} options={(['system', 'light', 'dark'] as const).map((v) => ({ value: v, label: g.themes[v] }))} />
        <Segmented label={g.accent} value={accent} onChange={setAccent} options={ACCENTS.map((v) => ({ value: v, label: g.accents[v] }))} />
        <Segmented label={g.eyes} value={eyes} onChange={setEyes} options={EYES.map((v) => ({ value: v, label: g.eyeStyles[v] }))} />
        <Segmented label={g.rest} value={rest} onChange={setRest} options={(['breathe', 'still'] as const).map((v) => ({ value: v, label: g.rests[v] }))} />
        {flag('reduceMotion', 'Réduire les animations')}
        {flag('increaseContrast', 'Augmenter le contraste')}
        {flag('reduceTransparency', 'Réduire la transparence')}
        <Segmented
          label={g.accents.system}
          value={macAccent}
          onChange={(v) => {
            setMacAccent(v);
            setA11y((p) => ({ ...p, accent: MAC_SAMPLES[v] }));
          }}
          options={(Object.keys(MAC_SAMPLES) as (keyof typeof MAC_SAMPLES)[]).map((v) => ({ value: v, label: g.macAccents[v] }))}
        />
      </header>
      <main className="gallery-page">
        {current.size ? (
          // Keyed: a page opens fresh, as its window would.
          <div key={page} className="gallery-frame" style={{ width: current.size[0], height: current.size[1] }}>
            <Window page={page} />
          </div>
        ) : page === 'orb' ? (
          <OrbStates eyes={eyes} rest={rest} />
        ) : page === 'band' ? (
          <BandStates />
        ) : page === 'drop' ? (
          <OrbDrop eyes={eyes} rest={rest} />
        ) : page === 'owner' ? (
          <OwnerReview eyes={eyes} rest={rest} />
        ) : page === 'demo' ? (
          <DemoTour onExit={() => setPage('components')} />
        ) : page === 'zone' ? (
          <ZoneSelections />
        ) : (
          <Components />
        )}
      </main>
    </div>
  );
}

/** Settings of the « Modèles » gallery pages: an OpenRouter key, one model typed for the wrong provider, one key missing. */
function modelsScenario(page: string) {
  for (const k of Object.keys(settingsValues)) delete settingsValues[k];
  answers.provider_keys_status = {};
  if (page === 'models:nokey') return;
  answers.provider_keys_status = { openrouter: true };
  settingsValues['models.preset'] = 'custom';
  settingsValues['models.custom'] = [
    { provider: 'openrouter', model: 'deepseek/deepseek-v4.1-flash-1017', label: 'DeepSeek: DeepSeek V4.1 Flash 1017', priceInPerM: 0.3, priceOutPerM: 1.2, tools: true, vision: true },
  ];
  settingsValues['models.roles'] = {
    general: { provider: 'openrouter', model: 'deepseek/deepseek-v4.1-flash-1017' },
    complex: { provider: 'anthropic', model: 'anthropic/claude-haiku-5.5' },
    vision: { provider: 'dashscope', model: 'qwen-vl' },
  };
}

function Window({ page }: { page: string }) {
  if (page.startsWith('models:')) {
    modelsScenario(page);
    return (
      <div className="settings-pane prefs-body">
        <div className="settings-content">
          <ModelSettings />
        </div>
      </div>
    );
  }
  modelsScenario('models:nokey');
  if (page.startsWith('setup:')) {
    const step = page.slice(6) as SetupStep;
    answers.setup_state = { step, completed: false };
    // Past the voice step its pack is in place (the assistant resumes no further than a waiting voice).
    const pastVoice = SETUP_STEPS.indexOf(step) > SETUP_STEPS.indexOf('voice');
    answers.voice_pack_status = { files: [], missingBytes: pastVoice ? 0 : 1.1e9, freeBytes: 40e9, downloading: false };
    return <SetupView />;
  }
  if (page.startsWith('graph:')) {
    const [, view, size] = page.split(':') as [string, 'constellation' | 'ring' | 'fan', 'few' | 'many'];
    return <GraphSample view={view} size={size} />;
  }
  switch (page) {
    case 'settings':
      return <SettingsShell />;
    case 'bubble':
      return (
        <div className="bubble">
          <div className="bubble-content">
            <ConfirmBox
              card={{ requestId: 'r1', tool: 'send_message', summary: `Envoyer « ${LONG} » à Awa sur WhatsApp`, risk: 'external', untrusted: true, expiresAt: now + 10 * 60_000 }}
              preview={null}
              inputBusy={false}
              onLost={() => undefined}
            />
          </div>
        </div>
      );
    case 'ask':
      return <AskInput />;
    case 'panel':
      return <Panel />;
    case 'alerts':
      return <AlertsWithCards />;
    case 'memory':
      return <MemoryView />;
    case 'meetings':
      return <MeetingsView />;
    case 'zone-editor':
      return <ZoneEditorSample />;
    default:
      return <Enroll />;
  }
}

/** A made-up capture drawn from the tokens (an invoice line for « Awa »), as the core would hand it. */
function sampleZone(localOnly: boolean): ZoneState {
  const c = document.createElement('canvas');
  [c.width, c.height] = [960, 520];
  const ctx = c.getContext('2d');
  const done = (image: string): ZoneState => ({ image, width: 960, height: 520, scale: 2, app: 'Safari', localOnly, masked: true });
  // No canvas (the test page): a blank picture.
  if (!ctx) return done('data:image/png;base64,iVBORw0KGgo=');
  const css = getComputedStyle(document.documentElement);
  const token = (n: string) => css.getPropertyValue(n).trim();
  ctx.fillStyle = token('--surface');
  ctx.fillRect(0, 0, 960, 520);
  ctx.fillStyle = token('--text');
  ctx.font = '600 34px -apple-system, sans-serif';
  ctx.fillText('Devis n° 2026-118 — Awa Mensah', 48, 90);
  ctx.font = '400 26px -apple-system, sans-serif';
  ctx.fillStyle = token('--text-2');
  ['Création du site · 1 200 €', 'Hébergement (12 mois) · 180 €', 'Total TTC · 1 656 €'].forEach((l, i) => ctx.fillText(l, 48, 170 + i * 56));
  ctx.fillStyle = token('--accent');
  ctx.fillRect(48, 380, 220, 64);
  ctx.fillStyle = token('--on-accent');
  ctx.fillText('Envoyer', 106, 422);
  // A protected window blacked out, as the core paints it.
  ctx.fillStyle = token('--band-ink');
  ctx.fillRect(640, 300, 320, 220);
  return done(c.toDataURL('image/png'));
}

function ZoneEditorSample() {
  const [zone] = useState(() => sampleZone(false));
  return <ZoneEditorView zone={zone} onAct={async () => undefined} onAsk={async () => ({ answer: 'Le bouton « Envoyer » est actif ; le total TTC inclut une TVA de 20 %.' })} />;
}

/** The overlay's selection over a fake screen: before the drag, a zone, a zone at the edge. */
function ZoneSelections() {
  const samples: [string, { x: number; y: number; w: number; h: number } | null][] = [
    ['Avant de glisser', null],
    ['Zone choisie', { x: 90, y: 60, w: 260, h: 150 }],
    ['Au bord de l’écran', { x: 300, y: 190, w: 180, h: 110 }],
  ];
  return (
    <div className="gallery-grid">
      {samples.map(([label, box]) => (
        <figure key={label} className="gallery-zone">
          <div className="gallery-zone-screen zone-overlay" role="img" aria-label={label} style={{ position: 'relative', width: 480, height: 300 }}>
            <ZoneSelection box={box} width={480} height={300} scale={2} />
            {!box && <p className="zone-hint">{fr.zone.overlay.hint}</p>}
          </div>
          <figcaption>{label}</figcaption>
        </figure>
      ))}
    </div>
  );
}

/** The alerts window with two cards, sent as the core would. */
function AlertsWithCards() {
  useEffect(() => {
    const base = { body: LONG, at: now, late: false, recapId: null, actions: ['done', 'snooze', 'dismiss'] };
    const t = setTimeout(() => {
      void emit('daily-event', { kind: 'alert', alert: { ...base, id: 'reminder:a', type: 'reminder', title: 'Appeler Koffi pour le devis', reminderId: 'a' } });
      void emit('daily-event', { kind: 'alert', alert: { ...base, id: 'reminder:b', type: 'followup', title: LONG, reminderId: 'b', late: true } });
    }, 100);
    return () => clearTimeout(t);
  }, []);
  return <Alerts />;
}

/** One event per band state, with invented names (a long one to check the ellipsis). */
const BAND_SAMPLES: readonly [BandKind, BandEvent][] = [
  ['dictation', { type: 'start', kind: 'dictation' }],
  ['dictation', { type: 'start', kind: 'dictation', data: { phase: 'listening', preview: 'Rendez-vous avec Koffi demain à quinze heures' } }],
  ['meeting', { type: 'start', kind: 'meeting' }],
  ['drop', { type: 'start', kind: 'drop' }],
  ['call', { type: 'start', kind: 'call', data: { caller: 'Awa Mensah', app: 'FaceTime' } }],
  ['call', { type: 'start', kind: 'call', data: { caller: LONG, app: 'WhatsApp' } }],
  ['call', { type: 'start', kind: 'call', data: { app: 'Téléphone' } }],
  ['meeting', { type: 'start', kind: 'meeting', data: { app: 'Zoom' } }],
  ['proposal', { type: 'start', kind: 'proposal', data: { app: 'Zoom' } }],
  ['update', { type: 'start', kind: 'update', data: { version: '0.2.0' } }],
  ['notice', { type: 'start', kind: 'notice', data: { notice: 'folderRefused' } }],
  ['notice', { type: 'start', kind: 'notice', data: { notice: 'filesReceived', count: 3 } }],
];

/** Every band state, on a screen without a notch and around a notch (190 × 32 pt, a 14-inch MacBook Pro). */
function BandStates() {
  const at = Date.now() - 83_000;
  const notches: readonly (NotchSize | null)[] = [null, { width: 190, height: 32 }];
  return (
    <div>
      {notches.map((notch) => (
        <section key={notch ? 'notch' : 'flat'} className="gallery-section">
          <h2>{notch ? 'Avec encoche' : 'Sans encoche'}</h2>
          {BAND_SAMPLES.map(([kind, ev], i) => {
            const model = bandNext(bandNext(INITIAL_BAND, ev, at), { type: 'level', level: 0.25 + 0.1 * i }, at);
            const { width, height } = bandSize(kind, notch);
            const placed = notch ? { ...notch, left: (width - notch.width) / 2 } : null;
            return (
              <figure key={i} className="gallery-band">
                <div className="gallery-band-screen" style={{ width, height }}>
                  {notch && <span className="gallery-notch" style={{ width: notch.width, height: notch.height }} />}
                  <BandView state={kind} model={model} now={Date.now()} notch={placed} />
                </div>
                <figcaption>{kind}</figcaption>
              </figure>
            );
          })}
        </section>
      ))}
    </div>
  );
}

/**
 * A file given to the orb, phase by phase, in the orb window's size (the app icons here are Ifa's
 * own glyphs: the real ones come from the system at run time).
 */
function OrbDrop({ eyes, rest }: { eyes: EyeStyle; rest: RestPref }) {
  const input = useRef(createOrbInput()).current;
  const [zone, setZone] = useState<'open' | 'hover' | null>(null);
  const [gift, setGift] = useState<Gift | null>(null);
  const [chip, setChip] = useState<string | null>(null);
  const play = (phase: DropPhase, said: string | null = null) => {
    input.drop = phase;
    input.dropAt = performance.now();
    // The file up and to the right of the orb, where the eyes look.
    input.cursor = [0.7, 0.45];
    input.wake();
    setZone(phase === 'open' || phase === 'hover' ? phase : null);
    setGift(phase === 'accepted' ? { icon: null, x: 150, y: 10, id: performance.now() } : null);
    setChip(said);
  };
  const steps: [string, () => void][] = [
    ['Fichier glissé (ailleurs)', () => play('open')],
    ['Au-dessus de l’orbe', () => play('hover')],
    ['Avalé', () => play('accepted', fr.orb.drop.given)],
    ['Avalé · rangé', () => play('accepted', 'Rangé dans Documents/Factures')],
    ['Refusé', () => play('refused')],
    ['Repos', () => play('idle')],
  ];
  return (
    <div className="gallery-drop">
      <div className="gallery-orb-frame orb-host">
        <Orb state="sleeping" label={fr.orb.label.sleeping} input={input} eyes={eyes} rest={rest} dropZone={zone} />
        <DropLayer gift={gift} chip={chip} size={160} />
      </div>
      <div className="gallery-row">
        {steps.map(([label, run]) => (
          <Button key={label} variant="secondary" size="small" onClick={run}>
            {label}
          </Button>
        ))}
      </div>
    </div>
  );
}

/** Every orb state side by side, each in the orb window's size. */
function OrbStates({ eyes, rest }: { eyes: EyeStyle; rest: RestPref }) {
  return (
    <div className="gallery-grid">
      {STATES.map((s) => (
        <figure key={s} className="gallery-orb">
          <div className="gallery-orb-frame">
            <Orb state={s} label={fr.orb.label[s]} eyes={eyes} rest={rest} />
          </div>
          <figcaption>
            {s} · {fr.orb.label[s]}
          </figcaption>
        </figure>
      ))}
    </div>
  );
}

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="gallery-section">
      <h2>{title}</h2>
      <div className="gallery-row">{children}</div>
    </section>
  );
}

function Components() {
  const [on, setOn] = useState(true);
  const [seg, setSeg] = useState('a');
  const [dialog, setDialog] = useState(false);
  return (
    <>
      <Section title="Button">
        <Button variant="primary">{fr.setup.continue}</Button>
        <Button variant="secondary">{fr.setup.back}</Button>
        <Button variant="plain">{fr.bubble.close}</Button>
        <Button variant="destructive" onClick={() => setDialog(true)}>
          {fr.memory.delete}
        </Button>
        <Button variant="primary" disabled>
          {fr.setup.continue}
        </Button>
        <Button variant="secondary" size="small">
          {fr.setup.back}
        </Button>
      </Section>
      <Section title="Switch · Segmented · Field">
        <Switch label={fr.settings.general.theme} hint={fr.settings.general.themeHint} checked={on} onChange={setOn} />
        <Segmented label="Segmented" value={seg} onChange={setSeg} options={[{ value: 'a', label: 'Auto' }, { value: 'b', label: 'Clair' }, { value: 'c', label: 'Sombre' }]} />
        <Field label={fr.setup.name.nameLabel} hint={fr.settings.general.firstNameHint} error={fr.prefs.daily.firstNameInvalid}>
          <input defaultValue="Awa" />
        </Field>
      </Section>
      <Section title="SettingsGroup · SettingRow">
        <div style={{ width: 520 }}>
          <SettingsGroup title={fr.settings.general.theme} footer={fr.settings.general.themeHint}>
            <SettingRow id="g.one" label={fr.settings.general.firstName} hint={fr.settings.general.firstNameHint} control={<Kbd shortcut="CommandOrControl+Shift+Space" />} />
            <SettingRow id="g.two" label={LONG} hint={LONG} control={<Badge tone="ok">{fr.prefs.screen.permissions.granted}</Badge>} />
          </SettingsGroup>
        </div>
      </Section>
      <Section title="Badge">
        {(['neutral', 'ok', 'warn', 'danger', 'accent'] as const).map((tone) => (
          <Badge key={tone} tone={tone}>
            {tone}
          </Badge>
        ))}
      </Section>
      <Section title="ProgressRing · DuMarks · Wordmark · BrandMark">
        <ProgressRing value={0.35} label="35 %" />
        <ProgressRing value={null} label="…" size={28} />
        {[0, 3, 8].map((n) => (
          <DuMarks key={n} filled={n} />
        ))}
        <DuMarks filled={5} marks={[1, 2, 1, 2, 2, 1, 2, 1]} />
        <Wordmark />
        <Wordmark size={28} />
        <BrandMark size="header" />
        <BrandMark size="sidebar" />
        <BrandMark size="about" />
      </Section>
      <Section title="Icon">
        {ICON_NAMES.map((n) => (
          <span key={n} className="gallery-icon" title={n}>
            <Icon name={n} size={18} />
          </span>
        ))}
      </Section>
      <Section title="PlainText (hostile)">
        <PlainText value={`\u202e<img src=x onerror=1>\u200bexe.pdf ${LONG}`} max={80} />
      </Section>
      {dialog && (
        <ConfirmDialog
          title={fr.memory.confirm.title}
          body={fr.memory.confirm.suffix}
          confirmLabel={fr.memory.confirm.delete}
          destructive
          onConfirm={() => setDialog(false)}
          onCancel={() => setDialog(false)}
        />
      )}
    </>
  );
}
