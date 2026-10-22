// @vitest-environment jsdom
import type { EntityRecord, EpisodeRecord, GraphNode } from '@ifa/protocol';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { GraphCanvasProps } from '../scene/GraphCanvas';
import type { GraphStore } from '../store';
import { THEME } from '../theme';
import { GraphView } from './GraphView';

afterEach(cleanup);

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
      case 'graph_cpu_arch':
        return 'x86_64';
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

/** Stands for the WebGL scene: shows the navigation and keeps the store it was given. */
let lastStore: GraphStore | null = null;
function FakeScene(p: GraphCanvasProps) {
  lastStore = p.store;
  const top = p.nav.stack[p.nav.stack.length - 1]!;
  return <div data-testid="scene" data-focus={top.level === 'overview' ? 'overview' : top.id} data-age={p.nav.timeAge} data-nodes={p.store.nodeCount} />;
}

const scene = () => screen.getByTestId('scene');

describe('GraphView', () => {
  it('lock_event_clears_store', async () => {
    const core = fakeCore([awa, call]);
    render(<GraphView invoke={core.invoke} listen={core.listen} Scene={FakeScene} />);
    await waitFor(() => expect(scene().dataset.nodes).toBe('2'));
    core.fire('memory-locked', null);
    expect(await screen.findByText('Votre mémoire est verrouillée')).toBeTruthy();
    expect(lastStore!.nodeCount).toBe(0);
  });

  it('empty_memory_shows_empty_state', async () => {
    const core = fakeCore([]);
    render(<GraphView invoke={core.invoke} listen={core.listen} Scene={FakeScene} />);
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
    render(<GraphView invoke={core.invoke} listen={core.listen} Scene={FakeScene} />);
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
    render(<GraphView invoke={core.invoke} listen={core.listen} Scene={FakeScene} />);
    await waitFor(() => expect(scene().dataset.nodes).toBe('1'));
    fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'il y a deux jours' } });
    await waitFor(() => expect(scene().dataset.age).toBe('2'));
    expect(search).toHaveBeenCalledWith({ params: { query: '', when: 'il y a deux jours', limit: 1 } });
    // Search never modifies anything.
    for (const [cmd] of core.invoke.mock.calls) expect(['memory_update', 'memory_forget', 'memory_pin', 'memory_merge']).not.toContain(cmd);
  });

  it('midnight_rebase_shifts_the_cursor', async () => {
    // M6: the old day travels with the action, so a context already rebuilt for the new day still shifts.
    let midnight: ((today: string) => void) | null = null;
    function MidnightScene(p: GraphCanvasProps) {
      midnight = p.onMidnight;
      return <FakeScene {...p} />;
    }
    const core = fakeCore([call]);
    render(<GraphView invoke={core.invoke} listen={core.listen} Scene={MidnightScene} />);
    await waitFor(() => expect(scene().dataset.nodes).toBe('1'));
    fireEvent.keyDown(window, { key: 'ArrowRight' });
    const before = Number(scene().dataset.age);
    const d = new Date();
    const tomorrow = new Date(d.getFullYear(), d.getMonth(), d.getDate() + 1, 12);
    const key = `${tomorrow.getFullYear()}-${String(tomorrow.getMonth() + 1).padStart(2, '0')}-${String(tomorrow.getDate()).padStart(2, '0')}`;
    act(() => midnight!(key));
    await waitFor(() => expect(Number(scene().dataset.age)).toBe(before + 1));
  });

  it('external_forget_pops_focus_and_clears_inspector', async () => {
    const core = fakeCore([awa, call], inspectorReads);
    render(<GraphView invoke={core.invoke} listen={core.listen} Scene={FakeScene} />);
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
    render(<GraphView invoke={core.invoke} listen={core.listen} Scene={FakeScene} />);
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
    render(<GraphView invoke={core.invoke} listen={core.listen} Scene={FakeScene} />);
    await waitFor(() => expect(scene().dataset.nodes).toBe('1'));
    core.fire('graph-focus', { id: 'episode:call' });
    fireEvent.click(await screen.findByRole('button', { name: 'Awa' }));
    await waitFor(() => expect(scene().dataset.focus).toBe('entity:awa'));
    expect(core.invoke).toHaveBeenCalledWith('memory_graph', { params: { ids: ['entity:awa'] } });
  });

  it('hidden_window_ends_the_layout_worker', async () => {
    const workers: { terminated: boolean }[] = [];
    class FakeWorker {
      terminated = false;
      onmessage: unknown = null;
      onerror: unknown = null;
      constructor() {
        workers.push(this);
      }
      postMessage() {}
      terminate() {
        this.terminated = true;
      }
    }
    vi.stubGlobal('Worker', FakeWorker);
    const setHidden = (h: boolean) => {
      Object.defineProperty(document, 'hidden', { configurable: true, get: () => h });
      act(() => void document.dispatchEvent(new Event('visibilitychange')));
    };
    try {
      const core = fakeCore([awa, call]);
      render(<GraphView invoke={core.invoke} listen={core.listen} Scene={FakeScene} />);
      await waitFor(() => expect(scene().dataset.nodes).toBe('2'));
      await waitFor(() => expect(workers.length).toBeGreaterThan(0));
      setHidden(true);
      expect(workers.every((w) => w.terminated)).toBe(true);
      const before = workers.length;
      setHidden(false);
      expect(workers.length).toBe(before + 1);
      expect(workers.at(-1)!.terminated).toBe(false);
    } finally {
      vi.unstubAllGlobals();
      Reflect.deleteProperty(document, 'hidden');
    }
  });

  it('graph_ignores_theme', async () => {
    // Light theme, more contrast and another accent on the root: the graph stays dark and gold.
    const root = document.documentElement;
    Object.assign(root.dataset, { theme: 'light', contrast: 'more', accent: 'brass' });
    try {
      const core = fakeCore([call]);
      const { container } = render(<GraphView invoke={core.invoke} listen={core.listen} Scene={FakeScene} />);
      await waitFor(() => expect(scene().dataset.nodes).toBe('1'));
      const view = container.querySelector<HTMLElement>('.graph-view')!;
      // Inline custom properties win over every `:root[data-…]` rule of tokens.css.
      expect(view.style.getPropertyValue('--bg')).toBe(THEME.background);
      expect(view.style.getPropertyValue('--surface')).not.toBe('');
      expect(view.style.getPropertyValue('--accent')).toBe(THEME.colors.day);
      expect(view.style.getPropertyValue('--text')).toMatch(/^rgba\(236, 233, 244/);
    } finally {
      for (const k of ['theme', 'contrast', 'accent']) delete root.dataset[k];
    }
  });

  it('inspector_delete_asks_in_the_house_dialog', async () => {
    const forget = vi.fn(() => ({ deleted: 1 }));
    const core = fakeCore([awa, call], { ...inspectorReads, memory_forget: forget });
    render(<GraphView invoke={core.invoke} listen={core.listen} Scene={FakeScene} />);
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
});
