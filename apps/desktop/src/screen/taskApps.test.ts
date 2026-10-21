import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import fr from '../i18n/fr.json';
import { SendGrantsView, TaskAppsView } from './TaskApps';
import { createSaver, revokeSendGrant, TASK_DEFAULTS, taskSettingsFromRaw, withBanner, type SendGrantItem } from './taskAppsStore';

describe('task settings', () => {
  it('task_settings_defaults', () => {
    expect(taskSettingsFromRaw({})).toEqual({
      whatsappClient: 'auto',
      recapScreen: 'announce',
      voiceConfirm: true,
      banners: { gmail: true, whatsapp: true },
    });
    expect(TASK_DEFAULTS).toEqual(taskSettingsFromRaw({}));
  });

  it('invalid_values_fall_back', () => {
    const s = taskSettingsFromRaw({
      'tasks.whatsapp_client': 'telegram',
      'tasks.recap_screen': 'web',
      'tasks.voice_confirm': 'no',
      'tasks.banners': { gmail: 'off', whatsapp: false },
    });
    expect(s).toEqual({ whatsappClient: 'auto', recapScreen: 'announce', voiceConfirm: false, banners: { gmail: true, whatsapp: false } });
    expect(taskSettingsFromRaw({ 'tasks.voice_confirm': null }).voiceConfirm).toBe(true);
    // One bad key never resets the others.
    expect(taskSettingsFromRaw({ 'tasks.whatsapp_client': 'web', 'tasks.recap_screen': 'off', 'tasks.voice_confirm': false, 'tasks.banners': 'off' })).toEqual({
      whatsappClient: 'web',
      recapScreen: 'off',
      voiceConfirm: false,
      banners: { gmail: true, whatsapp: true },
    });
    expect(taskSettingsFromRaw({ 'tasks.banners': null }).banners).toEqual({ gmail: true, whatsapp: true });
  });

  it('banner_switches_independent', () => {
    const off = withBanner(TASK_DEFAULTS.banners, 'gmail', false);
    expect(off).toEqual({ gmail: false, whatsapp: true });
    expect(withBanner(off, 'whatsapp', false)).toEqual({ gmail: false, whatsapp: false });
    expect(withBanner(off, 'gmail', true)).toEqual({ gmail: true, whatsapp: true });
    // Never mutates the previous value.
    expect(TASK_DEFAULTS.banners).toEqual({ gmail: true, whatsapp: true });
  });

  it('rapid_saves_run_in_order', async () => {
    const log: string[] = [];
    const pending: (() => void)[] = [];
    const invoke = (cmd: string, args: { key: string; value: unknown }) => {
      log.push(`start ${args.key}=${JSON.stringify(args.value)}`);
      return new Promise<void>((resolve) => pending.push(() => (log.push(`end ${args.key}`), resolve())));
    };
    const save = createSaver(invoke);
    const first = save('tasks.banners', { gmail: false, whatsapp: true });
    const second = save('tasks.banners', { gmail: false, whatsapp: false });
    await new Promise((r) => setTimeout(r, 0));
    expect(log).toEqual(['start tasks.banners={"gmail":false,"whatsapp":true}']);
    pending.shift()!();
    await first;
    await new Promise((r) => setTimeout(r, 0));
    expect(log.at(-1)).toBe('start tasks.banners={"gmail":false,"whatsapp":false}');
    pending.shift()!();
    await second;
  });

  it('failed_save_does_not_block_the_next', async () => {
    let n = 0;
    const save = createSaver(async () => {
      if (n++ === 0) throw new Error('down');
    });
    await expect(save('tasks.voice_confirm', false)).rejects.toThrow('down');
    await expect(save('tasks.voice_confirm', true)).resolves.toBeUndefined();
  });

  it('section_renders_choices_and_notes', () => {
    const html = renderToStaticMarkup(createElement(TaskAppsView, { settings: TASK_DEFAULTS, failed: false, onChange: () => undefined }));
    const t = fr.prefs.tasks;
    for (const s of [t.title, t.whatsapp.auto, t.whatsapp.desktop, t.whatsapp.web, t.recap.announce, t.recap.off, t.voice.hint, t.banners.note, t.privacy]) {
      expect(html).toContain(s);
    }
    expect(html).not.toContain(fr.prefs.saveFailed);
  });

  it('send_grants_list_and_revoke', async () => {
    const g: SendGrantItem = { automationId: 'auto-1', grantId: 'g1', appName: 'WhatsApp', createdAt: Date.UTC(2026, 9, 21, 12) };
    const t = fr.prefs.tasks.grants;
    const html = renderToStaticMarkup(createElement(SendGrantsView, { items: [g], failed: false, onRevoke: () => undefined }));
    expect(html).toContain(t.title);
    expect(html).toContain('WhatsApp · autorisé le 21/10/2026');
    expect(html).toContain(t.remove);
    expect(renderToStaticMarkup(createElement(SendGrantsView, { items: [], failed: false, onRevoke: () => undefined }))).toContain(t.empty);
    expect(renderToStaticMarkup(createElement(SendGrantsView, { items: null, failed: true, onRevoke: () => undefined }))).toContain(t.unavailable);
    // « Retirer »: the core deletes it, then the list is read back from the core.
    const calls: [string, unknown][] = [];
    let held = [g];
    const invoke = async <T,>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
      calls.push([cmd, args]);
      if (cmd === 'send_grant_revoke') held = held.filter((x) => x.automationId !== args?.automationId);
      return (cmd === 'send_grants_list' ? held : undefined) as T;
    };
    expect(await revokeSendGrant(invoke, 'auto-1')).toEqual([]);
    expect(calls).toEqual([
      ['send_grant_revoke', { automationId: 'auto-1' }],
      ['send_grants_list', undefined],
    ]);
  });
});
