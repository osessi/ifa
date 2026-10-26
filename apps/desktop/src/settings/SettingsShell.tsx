import { useCallback, useEffect, useRef, useState, type ComponentType } from 'react';
import { listen } from '@tauri-apps/api/event';
import fr from '../i18n/fr.json';
import { BrandMark } from '../ui/BrandMark';
import { Icon } from '../ui/Icon';
import { SaveToast } from '../ui/SaveToast';
import { SearchField } from './SearchField';
import { About } from './sections/About';
import { Daily } from './sections/Daily';
import { Dictation } from './sections/Dictation';
import { General } from './sections/General';
import { Memory } from './sections/Memory';
import { Models } from './sections/Models';
import { Modules } from './sections/Modules';
import { Notifications } from './sections/Notifications';
import { Privacy } from './sections/Privacy';
import { Screen } from './sections/Screen';
import { Triggers } from './sections/Triggers';
import { Transcription } from './sections/Transcription';
import { Voice } from './sections/Voice';
import { gotoTarget, SECTIONS, type SectionId } from './sections';
import { PANEL_ID, Sidebar } from './Sidebar';
import './settings.css';

/** How long a setting reached by search or a link stays outlined. */
const FOUND_MS = 1200;
/** A setting still absent after this (brain unavailable) is not waited for. */
const WAIT_MS = 5000;

const CONTENT: Record<SectionId, ComponentType> = {
  general: General,
  models: Models,
  voice: Voice,
  dictation: Dictation,
  transcription: Transcription,
  triggers: Triggers,
  daily: Daily,
  notifications: Notifications,
  memory: Memory,
  screen: Screen,
  privacy: Privacy,
  modules: Modules,
  about: About,
};

export function SectionContent({ section }: { section: SectionId }) {
  const Content = CONTENT[section];
  return <Content />;
}

const FOCUSABLE = 'input:not([disabled]), select:not([disabled]), textarea:not([disabled]), button:not([disabled]), [tabindex="0"]';

/**
 * Scrolls the element `id` of `root` into view, focuses it and outlines it for `FOUND_MS`,
 * waiting for it while its section loads. Returns the cancel function.
 */
function reveal(root: HTMLElement, id: string): () => void {
  let found: HTMLElement | null = null;
  let fade: number | undefined;
  const show = (el: HTMLElement) => {
    found = el;
    el.closest('details')?.setAttribute('open', '');
    const reduced = document.documentElement.dataset.reduceMotion !== undefined;
    el.scrollIntoView?.({ block: 'center', behavior: reduced ? 'auto' : 'smooth' });
    // The setting's own control takes the focus (VoiceOver reads it, the ring stays after the brass fades).
    const control = el.querySelector<HTMLElement>(FOCUSABLE);
    if (!control && !el.hasAttribute('tabindex')) el.tabIndex = -1;
    (control ?? el).focus({ preventScroll: true });
    el.setAttribute('data-found', '');
    fade = window.setTimeout(() => el.removeAttribute('data-found'), FOUND_MS);
  };
  const find = () => {
    const el = document.getElementById(id);
    return el && root.contains(el) ? el : null;
  };
  const observer = new MutationObserver(() => {
    const el = find();
    if (el) {
      stop();
      show(el);
    }
  });
  const giveUp = window.setTimeout(() => observer.disconnect(), WAIT_MS);
  const stop = () => {
    observer.disconnect();
    window.clearTimeout(giveUp);
  };
  const now = find();
  if (now) {
    window.clearTimeout(giveUp);
    show(now);
  } else observer.observe(root, { childList: true, subtree: true });
  return () => {
    stop();
    window.clearTimeout(fade);
    (found as HTMLElement | null)?.removeAttribute('data-found');
  };
}

/** Where the window was opened (`?section=…&anchor=…`, set by the core). */
function addressTarget() {
  const q = new URLSearchParams(window.location.search);
  return gotoTarget(q.get('section'), q.get('anchor'));
}

/** Settings window: section sidebar with search, and the selected section's settings. */
export function SettingsShell() {
  const [start] = useState(addressTarget);
  const [section, setSection] = useState<SectionId>(start?.section ?? 'general');
  // A new object at each request, so asking twice for the same setting reveals it again.
  const [target, setTarget] = useState<{ anchor: string } | null>(start?.anchor ? { anchor: start.anchor } : null);
  const search = useRef<HTMLInputElement>(null);
  const pane = useRef<HTMLDivElement>(null);

  const go = useCallback((s: SectionId, anchor?: string) => {
    setSection(s);
    setTarget(anchor ? { anchor } : null);
    if (!anchor) pane.current?.scrollTo?.({ top: 0 });
  }, []);

  useEffect(() => {
    const off = listen<{ section?: unknown; anchor?: unknown } | null>('settings-goto', (e) => {
      const t = gotoTarget(e.payload?.section, e.payload?.anchor);
      if (t) go(t.section, t.anchor);
    });
    return () => void off.then((f) => f()).catch(() => undefined);
  }, [go]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey && !e.altKey && !e.ctrlKey && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        search.current?.focus();
        search.current?.select();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  useEffect(() => (target && pane.current ? reveal(pane.current, target.anchor) : undefined), [target, section]);

  const icon = SECTIONS.find((s) => s.id === section)!.icon;
  return (
    <div className="settings">
      <aside className="settings-sidebar">
        <div className="settings-drag" data-tauri-drag-region />
        <div className="settings-brand" data-tauri-drag-region>
          <BrandMark size="sidebar" />
        </div>
        <SearchField inputRef={search} onChoose={(e) => go(e.section, e.id)}>
          <Sidebar section={section} onSelect={(s) => go(s)} />
        </SearchField>
      </aside>
      <div className="settings-main">
        <header className="settings-header" data-tauri-drag-region>
          <span className="settings-header-icon" aria-hidden="true">
            <Icon name={icon} size={14} />
          </span>
          <h1 className="settings-title" id="settings-title" data-tauri-drag-region>
            {fr.settings.nav.sections[section]}
          </h1>
        </header>
        <div ref={pane} className="settings-pane prefs-body" role="tabpanel" id={PANEL_ID} aria-labelledby="settings-title" tabIndex={-1}>
          <div className="settings-content" key={section}>
            <SectionContent section={section} />
          </div>
        </div>
      </div>
      <SaveToast />
    </div>
  );
}
