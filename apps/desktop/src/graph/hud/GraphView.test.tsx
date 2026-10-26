// @vitest-environment jsdom
import type { EntityRecord, EpisodeRecord, GraphEdge, GraphNode } from '@ifa/protocol';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { THEME } from '../theme';
import { GraphView } from './GraphView';

afterEach(cleanup);

// The accessibility preferences (reduced motion) come from the core: none here.
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(async () => null) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => undefined) }));

// jsdom has no 2D canvas: the constellation skips drawing (as a webview without one would).
HTMLCanvasElement.prototype.getContext = (() => null) as typeof HTMLCanvasElement.prototype.getContext;

// jsdom has no modal dialogs yet: the smallest stand-in for what ConfirmDialog uses.
HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
  this.open = true;
};
HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
  this.open = false;
};

const base = { importance: 0.5, pinned: false, localOnly: false };
const NOW = Date.now();
const awa: GraphNode = { ...base, id: 'entity:awa', kind: 'entity', subkind: 'person', label: 'Awa', firstAt: NOW - 3_600_000, lastAt: NOW - 3_600_000 };
const call: GraphNode = { ...base, id: 'episode:call', kind: 'episode', subkind: 'conversation', label: 'Appel avec Awa', firstAt: NOW - 3_600_000, lastAt: NOW - 3_600_000 };

const callRecord: EpisodeRecord = {
  kind: 'episode',
  id: 'call',
  ts: NOW - 3_600_000,
  endedAt: NOW - 3_000_000,
  source: 'conversation',
  title: 'Appel avec Awa',
  content: 'Awa rappelle demain pour le devis.',
  importance: 0.5,
  effectiveImportance: 0.5,
  pinned: false,
  localOnly: false,
  tainted: false,
  extraction: 'done',
  conversationId: null,
  compacted: false,
};
const awaRecord: EntityRecord = { kind: 'entity', id: 'awa', entityKind: 'person', name: 'Awa', aliases: [], firstSeenAt: NOW, lastSeenAt: NOW, mentionCount: 1, importance: 0.5, effectiveImportance: 0.5, pinned: false, localOnly: false };
/** The inspector's reads: the call (with Awa related), an empty day list. */
const inspectorReads: Record<string, Handler> = {
  memory_get: () => ({ record: callRecord, facts: [], episodes: [], entities: [awaRecord] }),
  memory_list: () => ({ items: [] }),
};

type Handler = (args: Record<string, unknown> | undefined) => unknown;

/** A fake core: memory commands answered from `items`, events fired by hand. */
function fakeCore(items: GraphNode[], extra: Record<string, Handler> = {}) {
  const listeners = new Map<string, ((e: { payload: unknown }) => void)[]>();
  const invoke = vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
    if (extra[cmd]) return extra[cmd]!(args);
    const p = (args?.params ?? {}) as { kinds?: string[]; ids?: string[] };
    switch (cmd) {
      case 'memory_graph':
        if (p.ids) return { nodes: items.filter((n) => p.ids!.includes(n.id)), edges: [], next: null };
        if (p.kinds?.includes('summary')) return { nodes: [], edges: [], next: null };
        return { nodes: items, edges: [], next: null };
      case 'graph_focus_take':
      case 'graph_keepout':
        return null;
      default:
        return null;
    }
  });
  const listen = async (event: string, cb: (e: { payload: unknown }) => void) => {
    listeners.set(event, [...(listeners.get(event) ?? []), cb]);
    return () => listeners.set(event, (listeners.get(event) ?? []).filter((f) => f !== cb));
  };
  const fire = (event: string, payload: unknown) => act(() => (listeners.get(event) ?? []).forEach((f) => f({ payload })));
  return { invoke, listen, fire };
}

/** The stage carries the view, the focus, the time cursor and the loaded count as data attributes. */
const scene = () => document.querySelector<HTMLElement>('[data-graph-stage]')!;

describe('GraphView', () => {
  it('lock_event_clears_store', async () => {
    const core = fakeCore([awa, call]);
    render(<GraphView invoke={core.invoke} listen={core.listen} />);
    await waitFor(() => expect(scene().dataset.nodes).toBe('2'));
    core.fire('memory-locked', null);
    expect(await screen.findByText('Votre mémoire est verrouillée')).toBeTruthy();
    expect(scene().dataset.nodes).toBe('0');
    // Nothing of the memory stays on screen.
    expect(screen.queryByText('Awa')).toBeNull();
  });

  it('empty_memory_shows_empty_state', async () => {
    const core = fakeCore([]);
    render(<GraphView invoke={core.invoke} listen={core.listen} />);
    expect(await screen.findByText('Votre mémoire est encore vide. Parlez avec Ifa, elle se remplira ici.')).toBeTruthy();
  });

  it('focus_event_flies_to_node', async () => {
    // Awa is not part of the first load; the focus event looks it up, then flies to it.
    const core = fakeCore([call], {
      memory_graph: (args) => {
        const p = (args?.params ?? {}) as { kinds?: string[]; ids?: string[] };
        if (p.ids) return { nodes: [awa].filter((n) => p.ids!.includes(n.id)), edges: [], next: null };
        return { nodes: p.kinds?.includes('summary') ? [] : [call], edges: [], next: null };
      },
    });
    render(<GraphView invoke={core.invoke} listen={core.listen} />);
    await waitFor(() => expect(scene().dataset.nodes).toBe('1'));
    core.fire('graph-focus', { id: 'entity:awa' });
    await waitFor(() => expect(scene().dataset.focus).toBe('entity:awa'));
    expect(core.invoke).toHaveBeenCalledWith('memory_graph', { params: { ids: ['entity:awa'] } });
  });

  it('time_phrase_search_jumps', async () => {
    const d = new Date();
    const range = { from: new Date(d.getFullYear(), d.getMonth(), d.getDate() - 2).getTime(), to: new Date(d.getFullYear(), d.getMonth(), d.getDate() - 1).getTime() };
    const search = vi.fn((args: Record<string, unknown> | undefined) => {
      const p = args!.params as { when?: string };
      return { hits: [], range: p.when ? range : null, mode: 'fts_only' };
    });
    const core = fakeCore([call], { memory_search: search });
    render(<GraphView invoke={core.invoke} listen={core.listen} />);
    await waitFor(() => expect(scene().dataset.nodes).toBe('1'));
    fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'il y a deux jours' } });
    await waitFor(() => expect(scene().dataset.age).toBe('2'));
    expect(search).toHaveBeenCalledWith({ params: { query: '', when: 'il y a deux jours', limit: 1 } });
    // Search never modifies anything.
    for (const [cmd] of core.invoke.mock.calls) expect(['memory_update', 'memory_forget', 'memory_pin', 'memory_merge']).not.toContain(cmd);
  });

  it('midnight_rebase_shifts_the_cursor', async () => {
    // M6: the old day travels with the action, so a context already rebuilt for the new day still shifts.
    const core = fakeCore([call]);
    render(<GraphView invoke={core.invoke} listen={core.listen} />);
    await waitFor(() => expect(scene().dataset.nodes).toBe('1'));
    fireEvent.keyDown(window, { key: 'ArrowRight' });
    const before = Number(scene().dataset.age);
    const d = new Date();
    const tomorrow = new Date(d.getFullYear(), d.getMonth(), d.getDate() + 1, 12).getTime();
    const now = vi.spyOn(Date, 'now').mockReturnValue(tomorrow);
    try {
      // Showing the window again checks the day (the timer does the same at midnight).
      act(() => void document.dispatchEvent(new Event('visibilitychange')));
      await waitFor(() => expect(Number(scene().dataset.age)).toBe(before + 1));
    } finally {
      now.mockRestore();
    }
  });

  it('external_forget_pops_focus_and_clears_inspector', async () => {
    const core = fakeCore([awa, call], inspectorReads);
    render(<GraphView invoke={core.invoke} listen={core.listen} />);
    await waitFor(() => expect(scene().dataset.nodes).toBe('2'));
    core.fire('graph-focus', { id: 'episode:call' });
    expect(await screen.findByText('Awa rappelle demain pour le devis.')).toBeTruthy();
    // Forgotten elsewhere (voice, memory window): the focus pops to its day, the text leaves the screen.
    core.fire('memory-changed', { kinds: ['episode'], upserted: [], deleted: ['episode:call'], full: false });
    await waitFor(() => expect(scene().dataset.focus).toMatch(/^\d{4}-\d{2}-\d{2}$/));
    expect(screen.queryByText('Awa rappelle demain pour le devis.')).toBeNull();
  });

  it('full_reload_without_the_focus_pops_it', async () => {
    const items = [awa, call];
    const core = fakeCore(items, inspectorReads);
    render(<GraphView invoke={core.invoke} listen={core.listen} />);
    await waitFor(() => expect(scene().dataset.nodes).toBe('2'));
    core.fire('graph-focus', { id: 'episode:call' });
    expect(await screen.findByText('Awa rappelle demain pour le devis.')).toBeTruthy();
    items.splice(items.indexOf(call), 1);
    core.fire('memory-changed', { kinds: [], upserted: [], deleted: [], full: true });
    await waitFor(() => expect(scene().dataset.focus).toMatch(/^\d{4}-\d{2}-\d{2}$/));
    expect(screen.queryByText('Awa rappelle demain pour le devis.')).toBeNull();
  });

  it('inspector_item_not_loaded_is_looked_up', async () => {
    // Awa is related to the call but not loaded: a click looks her up, then flies to her.
    const world = [awa, call];
    const core = fakeCore([call], {
      ...inspectorReads,
      memory_graph: (args) => {
        const p = (args?.params ?? {}) as { kinds?: string[]; ids?: string[] };
        if (p.ids) return { nodes: world.filter((n) => p.ids!.includes(n.id)), edges: [], next: null };
        return { nodes: p.kinds?.includes('summary') ? [] : [call], edges: [], next: null };
      },
    });
    render(<GraphView invoke={core.invoke} listen={core.listen} />);
    await waitFor(() => expect(scene().dataset.nodes).toBe('1'));
    core.fire('graph-focus', { id: 'episode:call' });
    fireEvent.click(await screen.findByRole('button', { name: 'Awa' }));
    await waitFor(() => expect(scene().dataset.focus).toBe('entity:awa'));
    expect(core.invoke).toHaveBeenCalledWith('memory_graph', { params: { ids: ['entity:awa'] } });
  });

  it('graph_ignores_theme', async () => {
    // Light theme, more contrast and another accent on the root: the graph stays dark and gold.
    const root = document.documentElement;
    Object.assign(root.dataset, { theme: 'light', contrast: 'more', accent: 'brass' });
    try {
      const core = fakeCore([call]);
      const { container } = render(<GraphView invoke={core.invoke} listen={core.listen} />);
      await waitFor(() => expect(scene().dataset.nodes).toBe('1'));
      const view = container.querySelector<HTMLElement>('.graph-view')!;
      // Inline custom properties win over every `:root[data-…]` rule of tokens.css.
      expect(view.style.getPropertyValue('--bg')).toBe(THEME.background);
      expect(view.style.getPropertyValue('--surface')).not.toBe('');
      expect(view.style.getPropertyValue('--accent')).toBe(THEME.brass.base);
      expect(view.style.getPropertyValue('--text')).toBe('#E8ECF1');
    } finally {
      for (const k of ['theme', 'contrast', 'accent']) delete root.dataset[k];
    }
  });

  it('inspector_delete_asks_in_the_house_dialog', async () => {
    const forget = vi.fn(() => ({ deleted: 1 }));
    const core = fakeCore([awa, call], { ...inspectorReads, memory_forget: forget });
    render(<GraphView invoke={core.invoke} listen={core.listen} />);
    await waitFor(() => expect(scene().dataset.nodes).toBe('2'));
    core.fire('graph-focus', { id: 'episode:call' });
    await screen.findByText('Awa rappelle demain pour le devis.');
    const ages = scene().dataset.age;
    fireEvent.click(screen.getByRole('button', { name: 'Supprimer…' }));
    const dialog = await screen.findByRole('alertdialog', { name: 'Supprimer définitivement\u202f?' });
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Annuler' }));
    // The graph's shortcuts sleep while the dialog is open; Enter never confirms.
    fireEvent.keyDown(window, { key: 'ArrowRight' });
    expect(scene().dataset.age).toBe(ages);
    const del = screen.getByRole('button', { name: 'Supprimer définitivement' });
    expect(fireEvent.keyDown(del, { key: 'Enter' })).toBe(false);
    // Escape (the dialog's cancel event) closes it without deleting.
    fireEvent(dialog, new Event('cancel', { cancelable: true }));
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    expect(forget).not.toHaveBeenCalled();
    // A deliberate click deletes.
    fireEvent.click(screen.getByRole('button', { name: 'Supprimer…' }));
    fireEvent.click(await screen.findByRole('button', { name: 'Supprimer définitivement' }));
    await waitFor(() => expect(forget).toHaveBeenCalledTimes(1));
  });

  describe('views', () => {
    const link: GraphEdge = { id: 'mention:call:awa', kind: 'mention', source: 'episode:call', target: 'entity:awa', label: null, weight: 1, firstAt: NOW, lastAt: NOW, validFrom: null, validTo: null, factId: null };
    /** Awa and the call, linked. */
    const linked = (extra: Record<string, Handler> = {}) =>
      fakeCore([awa, call], {
        ...inspectorReads,
        memory_graph: (args) => {
          const p = (args?.params ?? {}) as { kinds?: string[]; ids?: string[] };
          if (p.ids) return { nodes: [awa, call].filter((n) => p.ids!.includes(n.id)), edges: [link], next: null };
          return p.kinds?.includes('summary') ? { nodes: [], edges: [], next: null } : { nodes: [awa, call], edges: [link], next: null };
        },
        ...extra,
      });

    it('constellation_shows_every_hub_even_with_little_data', async () => {
      const core = fakeCore([call]);
      render(<GraphView invoke={core.invoke} listen={core.listen} />);
      await waitFor(() => expect(scene().dataset.nodes).toBe('1'));
      expect(scene().dataset.view).toBe('constellation');
      // Six categories around « Vous »; the empty ones wait, disabled.
      expect(screen.getAllByRole('button', { name: /en tout|rien pour l’instant/ })).toHaveLength(6);
      expect((screen.getByRole('button', { name: /^Personnes.*rien/ }) as HTMLButtonElement).disabled).toBe(true);
      expect(screen.getByRole('button', { name: /^Moments.*Appel avec Awa, 1 en tout/ })).toBeTruthy();
      expect(screen.getByText('Vous')).toBeTruthy();
    });

    it('hub_opens_the_fan_then_back_returns', async () => {
      const core = linked();
      render(<GraphView invoke={core.invoke} listen={core.listen} />);
      await waitFor(() => expect(scene().dataset.nodes).toBe('2'));
      fireEvent.click(screen.getByRole('button', { name: /^Personnes.*Awa/ }));
      await waitFor(() => expect(scene().dataset.view).toBe('faisceau'));
      expect(scene().dataset.focus).toBe('entity:awa');
      // One card (the call's category), open by default, and its list.
      const card = within(screen.getByRole('group', { name: 'Ce qui y est lié' })).getByRole('button', { name: /Moments/ });
      expect(card.getAttribute('aria-pressed')).toBe('true');
      // An item shows beside the fan; « Centrer » makes it the focus.
      fireEvent.click(within(screen.getByRole('list', { name: 'Moments' })).getByRole('button', { name: /Appel avec Awa/ }));
      expect(await screen.findByText('Awa rappelle demain pour le devis.')).toBeTruthy();
      expect(scene().dataset.focus).toBe('entity:awa');
      fireEvent.click(screen.getByRole('button', { name: 'Centrer sur cet élément' }));
      await waitFor(() => expect(scene().dataset.focus).toBe('episode:call'));
      // A moment's path is its time: back goes to its day (a fan of that day), then to the constellation.
      fireEvent.click(screen.getByRole('button', { name: 'Revenir en arrière' }));
      await waitFor(() => expect(scene().dataset.focus).toMatch(/^\d{4}-\d{2}-\d{2}$/));
      expect(scene().dataset.view).toBe('faisceau');
      fireEvent.click(screen.getByRole('button', { name: 'Revenir en arrière' }));
      await waitFor(() => expect(scene().dataset.view).toBe('constellation'));
    });

    it('overview_button_opens_the_ring_and_a_bead_its_fan', async () => {
      const core = linked();
      render(<GraphView invoke={core.invoke} listen={core.listen} />);
      await waitFor(() => expect(scene().dataset.nodes).toBe('2'));
      const toggle = screen.getByRole('button', { name: 'Aperçu des données' });
      fireEvent.click(toggle);
      expect(scene().dataset.view).toBe('ring');
      expect(toggle.getAttribute('aria-pressed')).toBe('true');
      // The card beside the ring follows the bead under the keyboard.
      const bead = screen.getByRole('button', { name: 'Awa, Personnes' });
      fireEvent.focus(bead);
      expect(within(screen.getByRole('complementary', { name: 'Élément survolé' })).getByText('personne')).toBeTruthy();
      fireEvent.click(bead);
      await waitFor(() => expect(scene().dataset.view).toBe('faisceau'));
      expect(scene().dataset.focus).toBe('entity:awa');
      // Esc closes the side panel, then goes back: to the ring, the overview the owner came from.
      fireEvent.keyDown(window, { key: 'Escape' });
      fireEvent.keyDown(window, { key: 'Escape' });
      await waitFor(() => expect(scene().dataset.view).toBe('ring'));
    });

    it('timeline_selection_survives_the_fan_and_clears', async () => {
      const core = linked();
      render(<GraphView invoke={core.invoke} listen={core.listen} />);
      await waitFor(() => expect(scene().dataset.nodes).toBe('2'));
      const track = screen.getByRole('slider', { name: 'Ligne du temps' });
      fireEvent.pointerDown(track, { clientX: 0, pointerId: 1 });
      fireEvent.pointerMove(track, { clientX: 50, pointerId: 1 });
      fireEvent.pointerUp(track, { clientX: 50, pointerId: 1 });
      expect(screen.getByRole('button', { name: 'Toute la période' })).toBeTruthy();
      // Out to the fan and back: the timeline remounts, the period is still applied and still clearable.
      const hub = screen.getByRole('button', { name: /^Personnes.*Awa/ });
      hub.focus();
      fireEvent.click(hub);
      await waitFor(() => expect(scene().dataset.view).toBe('faisceau'));
      // The hub unmounted with the view: the keyboard lands on the stage.
      expect(document.activeElement).toBe(scene());
      fireEvent.click(screen.getByRole('button', { name: 'Revenir en arrière' }));
      await waitFor(() => expect(scene().dataset.view).toBe('constellation'));
      fireEvent.click(screen.getByRole('button', { name: 'Toute la période' }));
      expect(screen.queryByRole('button', { name: 'Toute la période' })).toBeNull();
    });

    it('arrows_walk_a_hub_dots_and_open_one', async () => {
      const koffi: GraphNode = { ...awa, id: 'entity:koffi', label: 'Koffi', importance: 0.3 };
      const core = fakeCore([awa, koffi, call]);
      render(<GraphView invoke={core.invoke} listen={core.listen} />);
      await waitFor(() => expect(scene().dataset.nodes).toBe('3'));
      const hub = screen.getByRole('button', { name: /^Personnes.*Awa, 2 en tout/ });
      const ages = scene().dataset.age;
      fireEvent.keyDown(hub, { key: 'ArrowRight' });
      expect(screen.getByRole('status').textContent).toBe('Koffi, 1 sur 1');
      // The arrow stayed with the hub: the time cursor did not move.
      expect(scene().dataset.age).toBe(ages);
      fireEvent.click(hub);
      await waitFor(() => expect(scene().dataset.focus).toBe('entity:koffi'));
    });

    it('ring_card_forgets_only_after_confirmation', async () => {
      const forget = vi.fn(() => ({ ok: true }));
      const core = linked({ memory_forget: forget });
      render(<GraphView invoke={core.invoke} listen={core.listen} />);
      await waitFor(() => expect(scene().dataset.nodes).toBe('2'));
      fireEvent.click(screen.getByRole('button', { name: 'Aperçu des données' }));
      fireEvent.focus(screen.getByRole('button', { name: 'Awa, Personnes' }));
      const card = screen.getByRole('complementary', { name: 'Élément survolé' });
      fireEvent.click(within(card).getByRole('button', { name: 'Oublier…' }));
      await screen.findByRole('alertdialog');
      expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Annuler' }));
      fireEvent.click(screen.getByRole('button', { name: 'Annuler' }));
      await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
      expect(forget).not.toHaveBeenCalled();
      fireEvent.click(within(card).getByRole('button', { name: 'Oublier…' }));
      fireEvent.click(await screen.findByRole('button', { name: 'Supprimer définitivement' }));
      await waitFor(() => expect(forget).toHaveBeenCalledTimes(1));
      expect(forget).toHaveBeenCalledWith({ params: { targets: [{ kind: 'entity', id: 'awa' }] } });
      await waitFor(() => expect(screen.queryByRole('button', { name: 'Awa, Personnes' })).toBeNull());
    });

    it('ask_ifa_sends_the_id_once_per_click_from_ring_and_fan', async () => {
      const asked = vi.fn(() => 'turn-1');
      const core = linked({ agent_ask_about: asked });
      render(<GraphView invoke={core.invoke} listen={core.listen} />);
      await waitFor(() => expect(scene().dataset.nodes).toBe('2'));
      fireEvent.click(screen.getByRole('button', { name: 'Aperçu des données' }));
      fireEvent.focus(screen.getByRole('button', { name: 'Awa, Personnes' }));
      // Shown, never sent on its own.
      const card = screen.getByRole('complementary', { name: 'Élément survolé' });
      expect(asked).not.toHaveBeenCalled();
      fireEvent.click(within(card).getByRole('button', { name: 'Demander à Ifa' }));
      expect(asked).toHaveBeenCalledTimes(1);
      // Only the id crosses: the brain reads the label itself.
      expect(asked).toHaveBeenLastCalledWith({ id: 'entity:awa' });
      // The fan's side panel has it too.
      fireEvent.click(within(card).getByRole('button', { name: 'Voir ses liens' }));
      await waitFor(() => expect(scene().dataset.view).toBe('faisceau'));
      fireEvent.click(await within(screen.getByRole('complementary', { name: 'Ce qui s’est passé' })).findByRole('button', { name: 'Demander à Ifa' }));
      expect(asked).toHaveBeenCalledTimes(2);
      expect(asked).toHaveBeenLastCalledWith({ id: 'entity:awa' });
    });

    it('category_chip_filters_the_hubs', async () => {
      const core = linked();
      render(<GraphView invoke={core.invoke} listen={core.listen} />);
      await waitFor(() => expect(scene().dataset.nodes).toBe('2'));
      const chip = within(screen.getByRole('group', { name: 'Types affichés' })).getByRole('button', { name: 'Personnes' });
      fireEvent.click(chip);
      expect(chip.getAttribute('aria-pressed')).toBe('false');
      expect(screen.queryByRole('button', { name: /^Personnes.*Awa/ })).toBeNull();
      expect(screen.getByRole('button', { name: /^Moments.*en tout/ })).toBeTruthy();
    });
  });
});
