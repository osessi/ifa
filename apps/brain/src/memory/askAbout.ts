import type { GraphNode } from '@ifa/protocol';
import { ASK_ABOUT_FR } from '../agent/prompts.fr.js';
import { wrapUntrusted } from '../legba/untrusted.js';

/** Characters of a label given to the turn. */
const LABEL_MAX = 200;

/**
 * « Demander à Ifa » about one graph element: a fixed question (trusted) and the element's label, which may come
 * from an email, a page or a message, wrapped as untrusted memory data. The turn's trigger is `graph`, not an
 * owner's words: it starts tainted, its side effects and screen actions wait for the owner's confirmation.
 */
export function askAboutTurn(node: Pick<GraphNode, 'kind' | 'label' | 'localOnly'>): {
  text: string;
  trigger: 'graph';
  untrustedSource: 'memory';
  /** A local-only element keeps the turn on local models (refused when there is none). */
  localOnly: boolean;
} {
  const head = node.kind === 'entity' ? ASK_ABOUT_FR.entity : ASK_ABOUT_FR.moment;
  const label = Array.from(node.label).slice(0, LABEL_MAX).join('');
  return {
    text: `${head}\n${wrapUntrusted({ source: 'memory', content: JSON.stringify({ label }) }).text}`,
    trigger: 'graph',
    untrustedSource: 'memory',
    localOnly: node.localOnly,
  };
}
