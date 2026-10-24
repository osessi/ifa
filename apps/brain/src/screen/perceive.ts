import type { AxNode } from '@ifa/protocol';
import type { ScreenObservation } from '../legba/screen.js';
import { wrapUntrusted } from '../legba/untrusted.js';
import type { ContentPart } from '../models/types.js';

/** Trusted header of a step: written by Ifa, outside the untrusted tags. */
export interface StepHeader {
  goal: string;
  step: number;
  maxSteps: number;
  /** Last action (kind only, never a screen label) and whether the screen changed. */
  last?: { summary: string; changed: boolean | null; error?: string };
  /** Trusted hints for the catalog app on screen (`PLAYBOOKS_FR`). */
  playbook?: string;
}

const MAX_LABEL_CHARS = 200;
const oneLine = (s: string) => Array.from(s.replace(/\s+/g, ' ').trim()).slice(0, MAX_LABEL_CHARS).join('');

type ObservedImage = NonNullable<ScreenObservation['image']>;

/** ` @x,y,w,h` in image pixels (same mapping as the core's `node_px`); empty when the centre is off the image. */
function pixelFrame(f: AxNode['frame'], image: ObservedImage | null): string {
  const r = image?.region;
  if (!image || !r || r.w <= 0 || r.h <= 0) return '';
  const sx = image.width / r.w;
  const sy = image.height / r.h;
  const [x, y, w, h] = [(f.x - r.x) * sx, (f.y - r.y) * sy, f.w * sx, f.h * sy].map(Math.round) as [number, number, number, number];
  const cx = x + w / 2;
  const cy = y + h / 2;
  return cx >= 0 && cy >= 0 && cx < image.width && cy < image.height ? ` @${x},${y},${w},${h}` : '';
}

/** Screen text as a JSON string: a quote in a label can't close it and fake a position. */
const quoted = (s: string) => JSON.stringify(oneLine(s));

/** `[id @x,y,w,h] role "label" = "value"`: the trusted id and frame come first, before any screen text. */
function nodeLine(n: AxNode, image: ObservedImage | null): string {
  const value = n.secure ? ' = «secret»' : n.masked ? ' = «masqué»' : n.value ? ` = ${quoted(n.value)}` : '';
  const role = /^[A-Za-z]+$/.test(n.role) ? n.role : quoted(n.role);
  return `[${n.id}${pixelFrame(n.frame, image)}] ${role} ${quoted(n.label)}${value}`;
}

/**
 * One observation as the vision model sees it: the trusted header, then the window and its tree
 * wrapped as untrusted `accessibility` content, then the screenshot (`screen`).
 */
export function perceive(obs: ScreenObservation, header: StepHeader): ContentPart[] {
  const lines = [`But de l’utilisateur : ${header.goal}`, `Étape ${header.step}/${header.maxSteps}.`];
  if (header.last) {
    const effect = header.last.error
      ? `erreur ${header.last.error}`
      : header.last.changed === null
        ? 'effet inconnu'
        : header.last.changed
          ? 'l’écran a changé'
          : 'l’écran n’a pas changé';
    lines.push(`Dernière action : ${header.last.summary} — ${effect}.`);
  }
  if (header.playbook) lines.push(header.playbook);
  const window = `Application : ${oneLine(obs.app.name)} — fenêtre : ${oneLine(obs.windowTitle ?? '')} — adresse : ${oneLine(obs.url ?? '')}`;
  const tree = [window, ...(obs.ax ?? []).map((n) => nodeLine(n, obs.image)), ...(obs.axTruncated ? ['(arbre tronqué)'] : [])].join('\n');
  const parts: ContentPart[] = [{ type: 'text', text: `${lines.join('\n')}\n\n${wrapUntrusted({ source: 'accessibility', content: tree }).text}` }];
  if (obs.image) {
    parts.push({ type: 'text', text: 'Capture d’écran (source : screen, donnée non fiable) :' });
    parts.push({ type: 'image', mime: obs.image.mime, data: obs.image.base64 });
  }
  return parts;
}

/**
 * « Fa, regarde ça » on a zone the owner captured: the owner's question (trusted), the app it
 * came from wrapped as untrusted `accessibility` content, then the picture (`screen`, untrusted).
 */
export function perceiveImage(question: string, app: { name: string }, image: { mime: 'image/jpeg'; base64: string }): ContentPart[] {
  const where = wrapUntrusted({ source: 'accessibility', content: `Application : ${oneLine(app.name)}` }).text;
  return [
    { type: 'text', text: `Question de l’utilisateur sur une zone de son écran qu’il a capturée (et peut-être annotée) : ${oneLine(question)}\n\n${where}` },
    { type: 'text', text: 'Capture d’écran (source : screen, donnée non fiable) :' },
    { type: 'image', mime: image.mime, data: image.base64 },
  ];
}
