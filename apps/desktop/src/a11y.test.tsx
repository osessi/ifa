// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, configure, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import fr from './i18n/fr.json';
import tokensCss from './theme/tokens.css?raw';
import { contrastRatio, parseTokens } from './theme/contrast';
import type { OrbState } from './orb/orbState';

// Generous timeouts: the suite runs beside others on a busy machine.
configure({ asyncUtilTimeout: 4000 });

// Long fixture strings: names that would push a row wider than its window if nothing wraps.
const LONG = 'Jean-Christophe Dupont-Hounkpatin de la Concertation Régionale des Coopératives Agricoles';
const now = Date.now();
const day = 86_400_000;

const episode = (id: string) => ({
  kind: 'episode', id, ts: now - day, endedAt: now - day + 60_000, source: 'voice', title: LONG, content: `${LONG}, ${LONG}`,
  importance: 0.5, effectiveImportance: 0.5, pinned: false, localOnly: false, tainted: false, extraction: 'done', conversationId: null, compacted: false,
});
const fact = {
  kind: 'fact', id: 'f1', subjectId: 'e1', subjectName: 'Awa', predicate: 'travaille_chez', objectId: null, objectName: null, value: LONG,
  statement: `Awa travaille chez ${LONG}`, level: 'fact', exclusive: false, validFrom: null, validTo: null, recordedAt: now, status: 'active',
  confidence: 0.9, importance: 0.5, effectiveImportance: 0.5, pinned: false, userEdited: false, localOnly: false, tainted: false, sourceEpisodeIds: [],
};
const entity = {
  kind: 'entity', id: 'e1', entityKind: 'person', name: LONG, aliases: ['Koffi'], firstSeenAt: now - 9 * day, lastSeenAt: now, mentionCount: 3,
  importance: 0.5, effectiveImportance: 0.5, pinned: false, localOnly: false,
};
const summary = {
  kind: 'summary', id: 's1', period: 'day', periodStart: '2026-10-21', periodEnd: '2026-10-21', content: LONG,
  stats: { conversations: 2, newFacts: 1, activity: [{ app: 'Notes', minutes: 30 }] }, localOnly: true, model: null, createdAt: now,
};
const memoryList: Record<string, unknown[]> = { episode: [episode('ep1')], fact: [fact], entity: [entity], summary: [summary] };

const libEntry = {
  id: 'qwen-small', label: LONG, repo: 'org/repo', revision: 'main', file: 'model.gguf', sizeBytes: 2e9, sha256: null, license: 'apache-2.0',
  source: 'recommended', tiers: [], recommended: true, fits: true, installed: false, verified: false, download: null,
};

// Fake core: valid fixture states; no window, no network, no macOS prompt.
const answers: Record<string, unknown> = {
  setup_state: { step: 'welcome', completed: false },
  voice_status: { state: 'idle', enrolled: true, mic: 'authorized', enrolling: false },
  voice_pack_status: { files: [], missingBytes: 1.1e9, freeBytes: 40e9, downloading: false },
  voice_list_voices: [],
  screen_permissions: { screenRecording: 'denied', accessibility: 'granted' },
  a11y_prefs: { reduceMotion: false, increaseContrast: false, reduceTransparency: false },
  models_catalog: {
    entries: [],
    presets: {
      economique: { general: { provider: 'deepseek', model: 'ds-a' }, complex: { provider: 'deepseek', model: 'ds-b' }, vision: null },
      premium: { general: { provider: 'anthropic', model: 'an-a' }, complex: { provider: 'anthropic', model: 'an-a' }, vision: null },
      local: { general: null, complex: null, vision: null },
    },
  },
  provider_keys_status: {},
  custom_provider_keys_status: {},
  custom_providers_get: [],
  usage_summary: { rows: [] },
  models_local_library: { tier: 'cpu', detectedTier: 'cpu', freeBytes: 41e9, dir: '', models: [libEntry] },
  memory_stats: {
    episodes: 1, facts: 1, entities: 1, summaries: 1, pendingExtraction: 0, waitingLocal: 0, dbBytes: 1e6, storageHistory: [],
    embeddingState: 'ready', embeddingMode: 'hybrid', pressure: null,
  },
  activity_filter_get: { filter: { neverBundleIds: [], neverTitlePatterns: [] }, floor: { neverBundleIds: [], neverTitlePatterns: [] } },
  denied_apps_get: ['com.exemple.banque'],
  denied_sites_get: ['banque.exemple'],
  credentials_list: [{ id: 'c1', site: 'banque.exemple', username: LONG }],
  calendar_status: 'not_determined',
  panel_snapshot: {
    reminders: [{ id: 'r1', title: LONG, dueAt: now, state: 'ringing', late: false }],
    tasks: [{ id: 't1', title: LONG, status: 'open', dueAt: null }],
    jobs: [{ id: 'j1', kind: 'other', label: LONG, startedAt: now, state: 'running' }],
    actions: [{ at: now, summary: LONG, status: 'ok' }],
    dnd: null,
    lastRecapId: null,
  },
  automations_list: {
    items: [{ id: 'a1', title: LONG, instruction: 'x', state: 'active', schedule: { times: ['18:00'], date: '2026-10-22', repeat: null }, nextRunAt: null, lastRun: null, sends: null }],
  },
  memory_merges: { candidates: [] },
  memory_screen_time: { days: [{ day: '2026-10-21', from: now - day, to: now, totalMinutes: 90, apps: [{ bundleId: 'com.apple.Notes', app: LONG, minutes: 90 }] }] },
  memory_audit_list: { rows: [{ id: 1, ts: now, actor: 'legba', action: 'tool.decision', tool: 'open', trigger: 'voice', outcome: 'approved', risk: 'external' }], next: null },
};

const windowSubs = new Map<string, Set<(e: { payload: unknown }) => void>>();
vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (cmd: string, args?: { params?: { kind?: string } }) => {
    if (cmd === 'settings_get') return null;
    if (cmd === 'memory_list') return { items: memoryList[args?.params?.kind ?? ''] ?? [], next: null };
    return answers[cmd] ?? null;
  }),
}));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => undefined) }));
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({ onFocusChanged: vi.fn(async () => () => undefined) }),
}));
vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({
    listen: vi.fn(async (name: string, cb: (e: { payload: unknown }) => void) => {
      const subs = windowSubs.get(name) ?? new Set();
      windowSubs.set(name, subs.add(cb));
      return () => subs.delete(cb);
    }),
  }),
}));
// The orb draws with WebGL, which jsdom lacks; its labels are checked from fr.json below.
vi.mock('./orb/Orb', () => ({ Orb: ({ label }: { label: string }) => <div role="img" aria-label={label} /> }));
vi.stubGlobal(
  'ResizeObserver',
  class {
    observe() {}
    disconnect() {}
  },
);
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const { SectionContent, SettingsShell } = await import('./settings/SettingsShell');
const { SECTIONS } = await import('./settings/sections');
const { SetupView } = await import('./setup/SetupView');
const { SETUP_STEPS } = await import('./setup/flow');
const { ConfirmBox } = await import('./agent/Bubble');
const { AskInput } = await import('./agent/AskInput');
const { Panel } = await import('./daily/Panel');
const { Alerts } = await import('./daily/Alerts');
const { MemoryView } = await import('./memory/MemoryView');
const { DuMarks } = await import('./ui/DuMarks');
const { ProgressRing } = await import('./ui/ProgressRing');
const { PermissionCard } = await import('./screen/PermissionsPanel');
const { PresetPicker } = await import('./agent/PresetPicker');
const { SettingRow } = await import('./ui/Group');
const { Triggers } = await import('./settings/sections/Triggers');

// Every widget VoiceOver must name, by its role.
const ROLES = ['button', 'textbox', 'searchbox', 'checkbox', 'radio', 'switch', 'tab', 'option', 'combobox', 'listbox', 'slider', 'spinbutton', 'menuitem'];
const CONTROLS = 'button, input:not([type="hidden"]), select, textarea, [role="switch"], [role="tab"], [role="radio"], [role="option"]';

/** The accessibility findings of what is rendered under `root`, one line each. */
function audit(root: HTMLElement, where: string): string[] {
  const named = new Set(ROLES.flatMap((role) => within(root).queryAllByRole(role, { name: /\S/, hidden: true })));
  const bad: string[] = [];
  const describe = (el: Element) => `${where}: <${el.tagName.toLowerCase()} ${el.getAttribute('type') ?? el.getAttribute('role') ?? ''}> « ${el.textContent?.trim().slice(0, 40)} »`;
  for (const el of root.querySelectorAll<HTMLElement>(CONTROLS)) {
    // A password field has no ARIA role: its label is read directly.
    const labelled = named.has(el) || (el instanceof HTMLInputElement && [...(el.labels ?? [])].some((l) => l.textContent?.trim()));
    if (!labelled && !el.getAttribute('aria-label')?.trim()) bad.push(`${describe(el)} has no accessible name`);
  }
  for (const el of root.querySelectorAll('img, svg, [role="img"]')) {
    const hidden = el.closest('[aria-hidden="true"]');
    const name = el.getAttribute('aria-label') ?? el.getAttribute('alt');
    if (!hidden && !(name !== null && (el.tagName === 'IMG' || name.trim()))) bad.push(`${describe(el)} is neither labelled nor hidden`);
  }
  for (const el of root.querySelectorAll('[tabindex]')) if (Number(el.getAttribute('tabindex')) > 0) bad.push(`${describe(el)} has a positive tabindex`);
  for (const el of root.querySelectorAll('[aria-describedby], [aria-labelledby], [aria-controls]')) {
    for (const attr of ['aria-describedby', 'aria-labelledby', 'aria-controls']) {
      for (const id of el.getAttribute(attr)?.split(/\s+/).filter(Boolean) ?? [])
        if (!document.getElementById(id)) bad.push(`${describe(el)} ${attr} points to a missing #${id}`);
    }
  }
  return bad;
}

const settle = () => act(async () => new Promise((r) => setTimeout(r, 30)));

beforeEach(() => windowSubs.clear());
afterEach(cleanup);

describe('accessibility', () => {
  it('the audit sees what it checks', () => {
    const { container } = render(
      <div>
        <button type="button">
          <svg />
        </button>
        <input />
        <span tabIndex={2} aria-describedby="nowhere" />
        <button type="button" aria-label={fr.bubble.close} />
        <label>
          {fr.setup.welcome.nameLabel} <input type="password" />
        </label>
      </div>,
    );
    expect(audit(container, 'x')).toEqual([
      'x: <button button> «  » has no accessible name',
      'x: <input > «  » has no accessible name',
      'x: <svg > «  » is neither labelled nor hidden',
      'x: <span > «  » has a positive tabindex',
      'x: <span > «  » aria-describedby points to a missing #nowhere',
    ]);
  });

  it('every_control_has_accessible_name in each settings section', async () => {
    const found: string[] = [];
    for (const s of SECTIONS) {
      const { container, unmount } = render(<SectionContent section={s.id} />);
      await settle();
      // Closed disclosures hold controls too.
      container.querySelectorAll('details').forEach((d) => d.setAttribute('open', ''));
      found.push(...audit(container, `settings/${s.id}`));
      unmount();
    }
    const { container } = render(<SettingsShell />);
    await settle();
    found.push(...audit(container, 'settings shell'));
    fireEvent.change(screen.getByRole('combobox', { name: fr.settings.search.label }), { target: { value: 'micro' } });
    found.push(...audit(container, 'settings search'));
    expect(found).toEqual([]);
  });

  it('every_control_has_accessible_name in each setup step', async () => {
    const found: string[] = [];
    for (const step of SETUP_STEPS) {
      answers.setup_state = { step, completed: false };
      const { container, unmount } = render(<SetupView />);
      await waitFor(() => expect(container.querySelector('.setup-title')).not.toBeNull());
      await settle();
      found.push(...audit(container, `setup/${step}`));
      unmount();
    }
    answers.setup_state = { step: 'welcome', completed: false };
    expect(found).toEqual([]);
  });

  it('every_control_has_accessible_name in the floating windows', async () => {
    const found: string[] = [];
    const card = { requestId: 'r1', tool: 'open', summary: LONG, risk: 'external' as const, untrusted: true, expiresAt: now + 60_000 };
    let r = render(<ConfirmBox card={card} preview={LONG} inputBusy={false} onLost={() => undefined} />);
    found.push(...audit(r.container, 'bubble confirm card'));
    r.unmount();

    r = render(<AskInput />);
    found.push(...audit(r.container, 'ask'));
    r.unmount();

    r = render(<Panel />);
    await screen.findAllByText(LONG);
    found.push(...audit(r.container, 'panel'));
    r.unmount();

    r = render(<Alerts />);
    await waitFor(() => expect(windowSubs.get('daily-event')?.size).toBeGreaterThan(0));
    const alert = {
      id: 'reminder:a', type: 'reminder', title: LONG.slice(0, 200), body: LONG, at: now, late: false, reminderId: 'r1', recapId: null,
      actions: ['done', 'snooze', 'reschedule', 'open_panel', 'mute', 'dismiss'],
    };
    act(() => windowSubs.get('daily-event')!.forEach((f) => f({ payload: { kind: 'alert', alert } })));
    expect(r.container.querySelectorAll('button').length).toBeGreaterThan(2);
    found.push(...audit(r.container, 'alerts'));
    r.unmount();
    expect(found).toEqual([]);
  });

  it('every_control_has_accessible_name in each memory tab', async () => {
    const { container } = render(<MemoryView />);
    const tabs = await screen.findAllByRole('tab');
    const found: string[] = [];
    for (const tab of tabs) {
      fireEvent.click(tab);
      await settle();
      found.push(...audit(container, `memory/${tab.textContent}`));
    }
    expect(tabs.length).toBe(Object.keys(fr.memory.tabs).length);
    expect(found).toEqual([]);
  });

  it('voiceover_labels', () => {
    // The orb: one label per state, consultation included.
    const states: Record<OrbState, true> = {
      sleeping: true, listening: true, thinking: true, consulting: true, acting: true, confirming: true, speaking: true, error: true, offline: true,
    };
    for (const s of Object.keys(states)) expect(fr.orb.label[s as OrbState], s).toMatch(/\S/);

    // Progress rings are named progress bars; the Du marks are decoration unless they carry the setup's progress.
    render(<ProgressRing value={0.4} label={fr.voice.settings.pack.title} />);
    expect(screen.getByRole('progressbar', { name: fr.voice.settings.pack.title }).getAttribute('aria-valuenow')).toBe('40');
    const { container } = render(<DuMarks filled={3} />);
    expect(container.querySelector('svg')!.getAttribute('aria-hidden')).toBe('true');
    render(<DuMarks filled={3} label="2 / 7" />);
    expect(screen.getByRole('img', { name: '2 / 7' })).toBeTruthy();

    // A permission's state is read as words, not a colour.
    render(<PermissionCard icon="monitor" title={fr.prefs.screen.permissions.screenRecording} state="denied" asked={false} onAllow={() => undefined} onOpenSettings={() => undefined} />);
    expect(screen.getByText(fr.prefs.screen.permissions.denied)).toBeTruthy();
  });
});

describe('keyboard and descriptions', () => {
  it('preset_picker_is_one_tab_stop_with_arrow_keys', () => {
    const cards = [
      { id: 'a', title: 'Économique', hint: 'h1' },
      { id: 'b', title: 'Premium', hint: 'h2' },
      { id: 'c', title: 'Local', hint: 'h3' },
    ];
    const picked: string[] = [];
    const { rerender } = render(<PresetPicker label="Préréglage" cards={cards} selected={null} onSelect={(id) => picked.push(id)} />);
    expect(screen.getAllByRole('radio').map((r) => r.tabIndex)).toEqual([0, -1, -1]);
    rerender(<PresetPicker label="Préréglage" cards={cards} selected="b" onSelect={(id) => picked.push(id)} />);
    const premium = screen.getByRole('radio', { name: 'Premium', description: 'h2' });
    expect(screen.getAllByRole('radio').map((r) => r.tabIndex)).toEqual([-1, 0, -1]);
    fireEvent.keyDown(premium, { key: 'ArrowDown' });
    fireEvent.keyDown(premium, { key: 'ArrowLeft' });
    expect(picked).toEqual(['c', 'a']);
    expect(document.activeElement).toBe(screen.getByRole('radio', { name: 'Économique' }));
  });

  it('setting_row_hint_describes_it_and_announces_changes', () => {
    render(<SettingRow id="x.y" label="Prénom" hint="Ifa vous appelle ainsi." control={<input aria-labelledby="x.y-label" aria-describedby="x.y-hint" />} />);
    expect(screen.getByRole('group', { name: 'Prénom', description: 'Ifa vous appelle ainsi.' })).toBeTruthy();
    expect(screen.getByRole('textbox', { name: 'Prénom', description: 'Ifa vous appelle ainsi.' })).toBeTruthy();
    expect(document.getElementById('x.y-hint')!.getAttribute('aria-live')).toBe('polite');
  });

  it('shortcut_recorder_lets_tab_through', () => {
    render(<Triggers />);
    const record = within(document.getElementById('triggers.text_shortcut')!).getByRole('button');
    fireEvent.click(record);
    expect(record.getAttribute('aria-pressed')).toBe('true');
    // Not prevented: the browser moves the focus, and the blur ends the recording.
    expect(fireEvent.keyDown(record, { key: 'Tab' })).toBe(true);
    expect(document.getElementById('triggers.text_shortcut-hint')?.textContent ?? '').not.toBe(fr.prefs.shortcut.invalid);
    fireEvent.blur(record);
    expect(record.getAttribute('aria-pressed')).toBe('false');
  });
});

// Stylesheets as text (tests read them raw).
const sheets = Object.entries(import.meta.glob<string>('./**/*.css', { query: '?raw', import: 'default', eager: true }));

/** Flat `selector → declarations` of a stylesheet, at-rule preludes prefixed to their selectors. */
function rules(css: string): { selector: string; body: string }[] {
  const src = css.replace(/\/\*[\s\S]*?\*\//g, '');
  const out: { selector: string; body: string }[] = [];
  const stack: string[] = [];
  let start = 0;
  for (let i = 0; i < src.length; i++) {
    if (src[i] === '{') {
      stack.push(src.slice(start, i).trim().replace(/\s+/g, ' '));
      start = i + 1;
    } else if (src[i] === '}') {
      const selector = stack.pop();
      if (selector && !selector.startsWith('@')) out.push({ selector: [...stack.filter((s) => s.startsWith('@')), selector].join(' '), body: src.slice(start, i) });
      start = i + 1;
    }
  }
  return out;
}
const all = sheets.flatMap(([path, css]) => rules(css).map((r) => ({ ...r, path })));

describe('styles', () => {
  it('focus_visible_ring_token', () => {
    // One ring for every focusable: an outline, which no component shadow can cover.
    const ring = all.find((r) => r.path === './theme/base.css' && r.selector === ':focus-visible');
    expect(ring?.body).toMatch(/outline:\s*3px solid var\(--focus-ring-color\)/);
    // Where the ring is turned off, the element is not keyboard-reachable on its own or its container shows the ring.
    const allowed = new Set([
      '.settings-search input:focus-visible', // the search field's pill shows the ring (:focus-within)
      '.settings-pane:focus-visible', // the tab panel, focused only to move the reading position
      '.settings-pane [data-found]:focus-visible', // the brass « found » ring stands for it, then the ring returns
      '.tile:focus-visible', // the tile's preview shows the ring
      '.setup-title:focus', // the heading, focused at each step for VoiceOver
      '.ask .ask-input', // the ask window is a single field, always focused
    ]);
    const off = all.filter((r) => /(^|;|\s)outline\s*:/.test(r.body) && r.selector !== ':focus-visible').map((r) => r.selector);
    expect(off.filter((s) => !allowed.has(s))).toEqual([]);
  });

  it('reduced_motion_respected_by_every_animation', () => {
    // Durations come from the --dur-* tokens (0 ms with « Réduire les animations »), or the rule is turned off for it.
    const reduceOff = new Set(
      all.filter((r) => /^:root\[data-reduce-motion\] /.test(r.selector) && /(animation|transition)\s*:\s*none/.test(r.body)).map((r) => r.selector.replace(/^:root\[data-reduce-motion\] /, '')),
    );
    const bad = all
      .filter((r) => !r.selector.startsWith('@media (prefers-reduced-motion'))
      .flatMap((r) => [...r.body.matchAll(/(?:^|;)\s*((?:animation|transition)(?:-duration)?)\s*:\s*([^;]+)/g)].map((m) => ({ ...r, value: m[2]!.trim() })))
      .filter((d) => d.value !== 'none' && /\d(ms|s)\b/.test(d.value.replace(/var\([^)]*\)/g, '')) && !reduceOff.has(d.selector))
      .map((d) => `${d.path} ${d.selector}: ${d.value}`);
    expect(bad).toEqual([]);
  });

  it('focus_ring_contrast_with_increased_contrast', () => {
    // « Augmenter le contraste »: the ring is the accent text colour, at least 3:1 on every surface.
    const sets = parseTokens(tokensCss);
    for (const name of ['light-more', 'dark-more'] as const) {
      const t = sets[name]!;
      expect(t['--focus-ring-color']).toBe('var(--accent-fg)');
      for (const bg of ['--bg', '--surface']) expect(contrastRatio(t['--accent-fg']!, t[bg]!), `${name} ${bg}`).toBeGreaterThanOrEqual(3);
    }
  });

  it('no_overflow_at_min_width', () => {
    // jsdom has no layout, so the guarantee is structural: long words break and flex children may shrink, and no
    // fixed width in the settings or setup windows exceeds their minimum size (settings 680 px, setup 640 px).
    expect(all.find((r) => r.path === './theme/base.css' && r.selector === ':root')?.body).toMatch(/overflow-wrap:\s*anywhere/);
    const wide = all
      .filter((r) => /^\.\/(settings|setup|ui)\//.test(r.path))
      .flatMap((r) => [...r.body.matchAll(/(?:^|;)\s*(width|min-width)\s*:\s*(\d+)px/g)].map((m) => ({ ...r, px: Number(m[2]) })))
      .filter((d) => d.px > (d.path.startsWith('./setup/') ? 640 : 680) - 2 * 24)
      .map((d) => `${d.path} ${d.selector}: ${d.px}px`);
    expect(wide).toEqual([]);
  });
});
