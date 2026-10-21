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
}

const MAX_LABEL_CHARS = 200;
const oneLine = (s: string) => Array.from(s.replace(/\s+/g, ' ').trim()).slice(0, MAX_LABEL_CHARS).join('');

function nodeLine(n: AxNode): string {
  const value = n.secure ? ' = «secret»' : n.masked ? ' = «masqué»' : n.value ? ` = "${oneLine(n.value)}"` : '';
  // shortcut: no coordinates, the core's frames are in screen points, not image pixels; add them once observe returns the capture region.
  return `[${n.id}] ${n.role} "${oneLine(n.label)}"${value}`;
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
  const window = `Application : ${oneLine(obs.app.name)} — fenêtre : ${oneLine(obs.windowTitle ?? '')} — adresse : ${oneLine(obs.url ?? '')}`;
  const tree = [window, ...(obs.ax ?? []).map(nodeLine), ...(obs.axTruncated ? ['(arbre tronqué)'] : [])].join('\n');
  const parts: ContentPart[] = [{ type: 'text', text: `${lines.join('\n')}\n\n${wrapUntrusted({ source: 'accessibility', content: tree }).text}` }];
  if (obs.image) {
    parts.push({ type: 'text', text: 'Capture d’écran (source : screen) :' });
    parts.push({ type: 'image', mime: obs.image.mime, data: obs.image.base64 });
  }
  return parts;
}
