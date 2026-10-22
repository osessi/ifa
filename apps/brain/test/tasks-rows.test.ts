import { describe, expect, it } from 'vitest';
import type { AxNode } from '@ifa/protocol';
import { rowsFromTree } from '../src/tasks/rows.js';

let seq = 0;
const n = (role: string, label: string, frame: AxNode['frame'], over: Partial<AxNode> = {}): AxNode => ({
  id: ++seq,
  role,
  label,
  value: null,
  secure: false,
  frame,
  enabled: true,
  focused: false,
  pressable: false,
  depth: 2,
  ...over,
});
const text = (label: string, x: number, y: number, over: Partial<AxNode> = {}) => n('AXStaticText', label, { x, y, w: 100, h: 16 }, over);

/** Gmail-like inbox: one AXRow per mail with sender, subject, snippet and time cells. */
function gmailTree(count: number): AxNode[] {
  const nodes: AxNode[] = [n('AXWebArea', 'Boîte de réception', { x: 0, y: 0, w: 1200, h: 900 }), text('Boîte de réception', 20, 60)];
  for (let i = 0; i < count; i++) {
    const y = 100 + i * 40;
    nodes.push(n('AXRow', '', { x: 0, y, w: 1200, h: 40 }));
    // Out of reading order on purpose: time first, sender last.
    nodes.push(text(`${10 - (i % 10)}:0${i % 10}`, 1100, y + 12));
    nodes.push(n('AXCell', '', { x: 100, y, w: 900, h: 40 }));
    nodes.push(text(`Koffi ${i}`, 100, y + 12));
    nodes.push(text(`Objet ${i}`, 300, y + 12));
    nodes.push(text(`Aperçu du message ${i}`, 500, y + 13));
  }
  return nodes;
}

describe('rowsFromTree', () => {
  it('rows_from_ax_rows', () => {
    const rows = rowsFromTree(gmailTree(8));
    expect(rows).toHaveLength(8);
    expect(rows[0]!.texts).toEqual(['Koffi 0', 'Objet 0', 'Aperçu du message 0', '10:00']);
    expect(rows[7]!.texts).toEqual(['Koffi 7', 'Objet 7', 'Aperçu du message 7', '3:07']);
    expect(rows.map((r) => r.frame.y)).toEqual([...rows.map((r) => r.frame.y)].sort((a, b) => a - b));
    // Cells inside a row are not rows of their own; text outside every row is not read.
    expect(rows.flatMap((r) => r.texts)).not.toContain('Boîte de réception');
  });

  it('rows_from_cells_without_rows', () => {
    const nodes: AxNode[] = [];
    for (const [i, name] of ['Awa', 'Zinsou', 'Koffi'].entries()) {
      const y = 80 + i * 72;
      nodes.push(n('AXCell', '', { x: 0, y, w: 400, h: 72 }));
      nodes.push(text(name, 70, y + 10));
      nodes.push(text('hier', 320, y + 10));
      nodes.push(text(`Message de ${name}`, 70, y + 40, { value: `Message de ${name}` }));
    }
    const rows = rowsFromTree(nodes);
    expect(rows.map((r) => r.texts)).toEqual([
      ['Awa', 'hier', 'Message de Awa'],
      ['Zinsou', 'hier', 'Message de Zinsou'],
      ['Koffi', 'hier', 'Message de Koffi'],
    ]);
  });

  it('rows_by_bands_without_containers', () => {
    const nodes = [
      text('Awa', 10, 100),
      text('10:42', 300, 102),
      text('Koffi', 10, 140),
      text('Hier', 300, 139),
      n('AXScrollArea', 'Discussions', { x: 0, y: 0, w: 400, h: 800 }),
    ];
    const rows = rowsFromTree(nodes);
    expect(rows.map((r) => r.texts)).toEqual([
      ['Awa', '10:42'],
      ['Koffi', 'Hier'],
    ]);
  });

  it('secure_and_masked_skipped', () => {
    const nodes = [
      n('AXRow', '', { x: 0, y: 0, w: 800, h: 40 }),
      text('  Awa  ', 10, 10),
      text('Awa', 200, 10),
      text('secret', 300, 10, { secure: true }),
      n('AXTextField', 'Champ', { x: 400, y: 10, w: 100, h: 16 }, { value: 'code 123456', masked: true }),
      text('x'.repeat(300), 500, 10),
      ...Array.from({ length: 20 }, (_, i) => text(`t${i}`, 600 + i, 10)),
    ];
    const [row] = rowsFromTree(nodes);
    expect(row!.texts).not.toContain('secret');
    expect(row!.texts.join(' ')).not.toContain('123456');
    expect(row!.texts.filter((t) => t === 'Awa')).toHaveLength(1);
    expect(row!.texts.length).toBeLessThanOrEqual(12);
    expect(Math.max(...row!.texts.map((t) => Array.from(t).length))).toBeLessThanOrEqual(200);
  });
});
