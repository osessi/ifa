import { describe, expect, it } from 'vitest';
import { addMark, arrowWings, boxBetween, extend, lineWidthFor, MAX_MARKS, parseMarks, serialise, startMark, undo, type Mark } from './annotate';

describe('annotate', () => {
  it('annotate_ops_serialise', () => {
    let marks: Mark[] = [];
    // An arrow: press, drag, release — only its end moves.
    let m = startMark('arrow', 'red', [0.1, 0.1]);
    m = extend(m, [0.3, 0.2]);
    m = extend(m, [0.5, 0.4]);
    marks = addMark(marks, m);
    expect(marks[0]!.points).toEqual([[0.1, 0.1], [0.5, 0.4]]);
    // A box dragged up and to the left.
    marks = addMark(marks, extend(startMark('box', 'yellow', [0.8, 0.8]), [0.6, 0.7]));
    expect(boxBetween(marks[1]!.points[0]!, marks[1]!.points[1]!)).toEqual({ x: 0.6, y: 0.7, w: expect.closeTo(0.2), h: expect.closeTo(0.1) });
    // A pen stroke keeps every point (past the edge: clamped).
    let pen = startMark('pen', 'blue', [0.2, 0.5]);
    for (const p of [[0.25, 0.52], [0.3, 0.55], [1.4, -2]] as const) pen = extend(pen, p);
    marks = addMark(marks, pen);
    expect(marks[2]!.points).toEqual([[0.2, 0.5], [0.2, 0.5], [0.25, 0.52], [0.3, 0.55], [1, 0]]);

    // Round trip, then undo.
    const back = parseMarks(serialise(marks));
    expect(back).toEqual(marks);
    expect(undo(back).map((x) => x.tool)).toEqual(['arrow', 'box']);
    expect(undo(undo(undo(undo(back))))).toEqual([]);
  });

  it('clicks_draw_nothing', () => {
    expect(addMark([], startMark('arrow', 'red', [0.5, 0.5]))).toEqual([]);
    expect(addMark([], extend(startMark('box', 'red', [0.5, 0.5]), [0.7, 0.5]))).toEqual([]);
    expect(addMark([], startMark('pen', 'red', [0.5, 0.5]))).toEqual([]);
  });

  it('parse_drops_what_is_malformed', () => {
    expect(parseMarks('nope')).toEqual([]);
    expect(parseMarks('{"tool":"arrow"}')).toEqual([]);
    const text = JSON.stringify([
      { tool: 'laser', ink: 'red', points: [[0, 0], [1, 1]] },
      { tool: 'box', ink: 'pink', points: [[0, 0], [1, 1]] },
      { tool: 'box', ink: 'red', points: [[0, 0]] },
      { tool: 'box', ink: 'white', points: [[-1, 0.5], [0.5, 9]] },
    ]);
    expect(parseMarks(text)).toEqual([{ tool: 'box', ink: 'white', points: [[0, 0.5], [0.5, 1]] }]);
  });

  it('marks_are_bounded', () => {
    let marks: Mark[] = [];
    for (let i = 0; i < MAX_MARKS + 5; i++) marks = addMark(marks, extend(startMark('arrow', 'red', [0, 0]), [0.5, 0.5]));
    expect(marks).toHaveLength(MAX_MARKS);
  });

  it('arrow_head_and_line_width', () => {
    const wings = arrowWings([0, 0], [100, 0], 15)!;
    // Both wings behind the tip, one either side.
    expect(wings.every(([x]) => x < 100)).toBe(true);
    expect(Math.sign(wings[0][1])).toBe(-Math.sign(wings[1][1]));
    expect(arrowWings([0, 0], [5, 0], 15)).toBeNull();
    expect(lineWidthFor(600)).toBe(3);
    expect(lineWidthFor(3000)).toBe(10);
  });
});
