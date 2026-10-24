import { useEffect, useLayoutEffect, useRef, useState, type FormEvent, type KeyboardEvent as ReactKeyboardEvent, type PointerEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { Badge } from '../ui/Badge';
import { Button } from '../ui/Button';
import { Icon, type IconName } from '../ui/Icon';
import { PlainText } from '../ui/PlainText';
import { addMark, drawMarks, extend, INKS, lineWidthFor, startMark, TOOLS, undo, type Ink, type Mark, type Pt, type Tool } from './annotate';
import './zone.css';

const t = fr.zone.editor;

/** What the core hands the editor (`zone_editor_state`). */
export interface ZoneState {
  image: string;
  width: number;
  height: number;
  scale: number;
  app: string;
  localOnly: boolean;
  masked: boolean;
}

export function parseZoneState(v: unknown): ZoneState | null {
  const s = v as ZoneState | null;
  const ok =
    !!s &&
    typeof s.image === 'string' &&
    s.image.startsWith('data:image/png;base64,') &&
    [s.width, s.height, s.scale].every((n) => typeof n === 'number' && Number.isFinite(n) && n > 0) &&
    typeof s.app === 'string';
  return ok ? { ...s, localOnly: s.localOnly === true, masked: s.masked === true } : null;
}

const TOOL_ICON: Record<Tool, IconName> = { arrow: 'arrow-up-right', box: 'square', pen: 'pen' };

/** The annotation inks from the tokens (drawn into the picture, so read as colours). */
function inkColours(): Record<Ink, string> {
  const css = getComputedStyle(document.documentElement);
  return Object.fromEntries(INKS.map((i) => [i, css.getPropertyValue(`--zone-ink-${i}`).trim() || 'currentColor'])) as Record<Ink, string>;
}

/** The capture with its marks, at its full size, as PNG base64 (no data-URL prefix). */
function render(img: HTMLImageElement, zone: ZoneState, marks: readonly Mark[]): string | null {
  const canvas = document.createElement('canvas');
  canvas.width = zone.width;
  canvas.height = zone.height;
  const ctx = canvas.getContext('2d');
  if (!ctx) return null;
  ctx.drawImage(img, 0, 0, zone.width, zone.height);
  drawMarks(ctx, marks, zone.width, zone.height, lineWidthFor(zone.width), inkColours());
  return canvas.toDataURL('image/png').split(',')[1] ?? null;
}

type Answer = { kind: 'answer'; text: string } | { kind: 'error'; text: string } | null;

/** The editor, given its zone (the window wraps it; the gallery shows it with fixtures). */
export function ZoneEditorView({ zone, onAct, onAsk }: { zone: ZoneState; onAct: (action: 'copy' | 'paste' | 'save' | 'close', png?: string) => Promise<unknown>; onAsk: (question: string, png: string) => Promise<unknown> }) {
  const [tool, setTool] = useState<Tool>('arrow');
  const [ink, setInk] = useState<Ink>('red');
  const [marks, setMarks] = useState<Mark[]>([]);
  const [drawing, setDrawing] = useState<Mark | null>(null);
  const [question, setQuestion] = useState('');
  const [asking, setAsking] = useState(false);
  const [answer, setAnswer] = useState<Answer>(null);
  const [failed, setFailed] = useState(false);
  const img = useRef<HTMLImageElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);

  // The marks over the picture, at the size it is shown.
  useLayoutEffect(() => {
    const c = canvas.current;
    const ctx = c?.getContext('2d');
    if (!c || !ctx) return;
    const { width, height } = c.getBoundingClientRect();
    const dpr = window.devicePixelRatio || 1;
    c.width = Math.round(width * dpr);
    c.height = Math.round(height * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, width, height);
    drawMarks(ctx, drawing ? [...marks, drawing] : marks, width, height, lineWidthFor(zone.width) * (width / zone.width), inkColours());
  });

  const at = (e: PointerEvent<HTMLCanvasElement>): Pt => {
    const r = e.currentTarget.getBoundingClientRect();
    return [(e.clientX - r.left) / Math.max(1, r.width), (e.clientY - r.top) / Math.max(1, r.height)];
  };
  const picture = () => (img.current ? render(img.current, zone, marks) : null);
  const act = async (action: 'copy' | 'paste' | 'save' | 'close') => {
    setFailed(false);
    const png = action === 'close' ? undefined : picture();
    if (action !== 'close' && !png) return setFailed(true);
    await onAct(action, png ?? undefined).catch(() => setFailed(true));
  };
  const ask = async (e?: FormEvent) => {
    e?.preventDefault();
    const q = question.trim();
    const png = picture();
    if (!q || !png || asking) return;
    setAsking(true);
    setAnswer(null);
    try {
      const res = (await onAsk(q, png)) as { answer?: unknown; message?: unknown } | null;
      if (typeof res?.answer === 'string') setAnswer({ kind: 'answer', text: res.answer });
      else setAnswer({ kind: 'error', text: typeof res?.message === 'string' ? res.message : t.failed });
    } catch {
      setAnswer({ kind: 'error', text: t.failed });
    } finally {
      setAsking(false);
    }
  };
  const keys = (e: ReactKeyboardEvent) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      void act('close');
    } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'z' && !(e.target instanceof HTMLInputElement)) {
      e.preventDefault();
      setMarks((m) => undo(m));
    }
  };

  return (
    <main className="zone-editor" onKeyDown={keys}>
      <header className="zone-bar" data-tauri-drag-region>
        <div className="zone-tools" role="toolbar" aria-label={t.toolbar}>
          {TOOLS.map((k) => (
            <button key={k} type="button" className="zone-tool" aria-pressed={tool === k} aria-label={t.tools[k]} title={t.tools[k]} onClick={() => setTool(k)}>
              <Icon name={TOOL_ICON[k]} size={16} />
            </button>
          ))}
          <span className="zone-sep" aria-hidden="true" />
          <span className="zone-inks" role="group" aria-label={t.color}>
            {INKS.map((i) => (
              <button key={i} type="button" className="zone-ink" data-ink={i} aria-pressed={ink === i} aria-label={t.colors[i]} title={t.colors[i]} onClick={() => setInk(i)} />
            ))}
          </span>
          <span className="zone-sep" aria-hidden="true" />
          <button type="button" className="zone-tool" aria-label={t.undo} title={t.undo} disabled={marks.length === 0} onClick={() => setMarks((m) => undo(m))}>
            <Icon name="undo" size={16} />
          </button>
        </div>
        <div className="zone-actions">
          <Button variant="plain" size="small" onClick={() => void act('close')}>
            {t.close}
          </Button>
          <Button variant="secondary" size="small" onClick={() => void act('save')}>
            {t.save}
          </Button>
          <Button variant="secondary" size="small" onClick={() => void act('copy')}>
            <Icon name="copy" size={14} /> {t.copy}
          </Button>
          <Button variant="primary" size="small" autoFocus onClick={() => void act('paste')}>
            <Icon name="paste" size={14} /> <PlainText value={fmt(t.paste, { app: zone.app })} max={60} />
          </Button>
        </div>
      </header>

      <section className="zone-table">
        <figure className="zone-plate" style={{ aspectRatio: `${zone.width} / ${zone.height}`, width: `min(100%, ${zone.width / zone.scale}px, calc((100vh - 240px) * ${zone.width / zone.height}))` }}>
          <img ref={img} src={zone.image} alt={fmt(t.from, { app: zone.app })} draggable={false} />
          <canvas
            ref={canvas}
            className="zone-marks"
            data-tool={tool}
            onPointerDown={(e) => {
              if (e.button !== 0) return;
              e.currentTarget.setPointerCapture?.(e.pointerId);
              setDrawing(startMark(tool, ink, at(e)));
            }}
            onPointerMove={(e) => drawing && setDrawing(extend(drawing, at(e)))}
            onPointerUp={() => {
              if (drawing) setMarks((m) => addMark(m, drawing));
              setDrawing(null);
            }}
          />
        </figure>
      </section>

      <footer className="zone-foot">
        <p className="zone-source">
          <PlainText value={fmt(t.from, { app: zone.app })} max={80} />
          {zone.masked && <Badge tone="neutral">{t.masked}</Badge>}
          {zone.localOnly && <Badge tone="ok">{t.localOnly}</Badge>}
        </p>
        <form className="zone-ask" onSubmit={(e) => void ask(e)}>
          <label className="zone-ask-label" htmlFor="zone-question">
            {t.askLabel}
          </label>
          <input id="zone-question" value={question} maxLength={500} placeholder={t.askPlaceholder} onChange={(e) => setQuestion(e.target.value)} />
          <Button variant="secondary" size="small" disabled={!question.trim() || asking} onClick={() => void ask()}>
            <Icon name="send" size={14} /> {asking ? t.asking : t.ask}
          </Button>
        </form>
        <div className="zone-answer" aria-live="polite" aria-label={t.answer}>
          {answer && (
            <p data-kind={answer.kind}>
              <PlainText value={answer.text} max={4000} multiline />
            </p>
          )}
          {failed && <p data-kind="error">{t.actFailed}</p>}
        </div>
      </footer>
    </main>
  );
}

/** The editor window (`?view=zone-editor`): reads its zone from the core. */
export function ZoneEditor() {
  const [zone, setZone] = useState<ZoneState | null | undefined>(undefined);
  useEffect(() => {
    invoke<unknown>('zone_editor_state')
      .then((v) => setZone(parseZoneState(v)))
      .catch(() => setZone(null));
  }, []);
  if (zone === undefined) return <main className="zone-editor zone-empty">{t.loading}</main>;
  if (zone === null) return <main className="zone-editor zone-empty">{t.gone}</main>;
  return <ZoneEditorView zone={zone} onAct={(action, png) => invoke('zone_act', { action, png })} onAsk={(question, png) => invoke('zone_ask', { question, png })} />;
}
