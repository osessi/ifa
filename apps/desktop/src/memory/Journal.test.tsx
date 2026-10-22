// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import fr from '../i18n/fr.json';
import { LegbaJournal } from './Journal';

const row = (id: number) => ({ id, ts: Date.now() - id * 1000, actor: 'legba', action: 'tool.decision', tool: 'open', trigger: 'voice', outcome: 'approved', risk: null });

afterEach(cleanup);

describe('Legba journal view', () => {
  it('more_loads_one_page_at_a_time', async () => {
    let release: (v: unknown) => void = () => undefined;
    const call = vi.fn(async (_cmd: string, args: { params?: { before?: number } }) => {
      if (!args.params?.before) return { rows: [row(1), row(2)], next: 2 };
      return new Promise((r) => (release = r));
    });
    render(<LegbaJournal call={call as never} fail={() => undefined} version={0} />);
    const more = await screen.findByRole('button', { name: fr.memory.more });
    fireEvent.click(more);
    fireEvent.click(more);
    expect(call.mock.calls.filter(([, a]) => a.params?.before)).toHaveLength(1);
    expect((more as HTMLButtonElement).disabled).toBe(true);
    await act(async () => release({ rows: [row(3)], next: null }));
    expect(screen.getAllByRole('listitem')).toHaveLength(3);
  });

  it('failed_first_load_offers_retry', async () => {
    const fail = vi.fn();
    let ok = false;
    const call = vi.fn(async () => {
      if (!ok) throw new Error('brain');
      return { rows: [row(1)], next: null };
    });
    render(<LegbaJournal call={call as never} fail={fail} version={0} />);
    const retry = await screen.findByRole('button', { name: fr.setup.retry });
    expect(fail).toHaveBeenCalledTimes(1);
    ok = true;
    fireEvent.click(retry);
    expect(await screen.findAllByRole('listitem')).toHaveLength(1);
  });
});
