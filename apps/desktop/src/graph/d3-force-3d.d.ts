// Minimal types for the part of d3-force-3d the layout worker uses (the package ships none).
declare module 'd3-force-3d' {
  export interface SimNode {
    x: number;
    y: number;
    z: number;
    vx?: number;
    vy?: number;
    vz?: number;
    fx?: number | null;
    fy?: number | null;
    fz?: number | null;
    index?: number;
  }
  type Accessor<T> = number | ((node: SimNode, i: number, nodes: SimNode[]) => T);
  export interface Force {
    (alpha: number): void;
  }
  export interface PositionForce extends Force {
    strength(s: Accessor<number>): this;
  }
  export interface CollideForce extends Force {
    radius(r: Accessor<number>): this;
  }
  export interface ManyBodyForce extends Force {
    strength(s: Accessor<number>): this;
    distanceMax(d: number): this;
  }
  export interface Simulation {
    stop(): this;
    tick(iterations?: number): this;
    alpha(): number;
    force(name: string, force: Force | null): this;
  }
  export function forceSimulation(nodes: SimNode[], numDimensions?: number): Simulation;
  export function forceX(x: Accessor<number>): PositionForce;
  export function forceY(y: Accessor<number>): PositionForce;
  export function forceZ(z: Accessor<number>): PositionForce;
  export function forceCollide(radius?: Accessor<number>): CollideForce;
  export function forceManyBody(): ManyBodyForce;
}
