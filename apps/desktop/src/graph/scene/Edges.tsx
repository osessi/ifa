import { useFrame } from '@react-three/fiber';
import { useEffect, useMemo } from 'react';
import * as THREE from 'three';
import { EDGE_KIND, EMPTY_EDGE } from '../store';
import { THEME, typeColor } from '../theme';
import type { SceneShared } from './GraphCanvas';
import { EDGE_FRAGMENT, EDGE_VERTEX } from './shaders';

const ALPHA = new Float32Array(4);
for (const [kind, i] of Object.entries(EDGE_KIND)) ALPHA[i] = THEME.edgeAlpha[kind as keyof typeof EDGE_KIND];

/**
 * Every link in one `LineSegments` draw call, packed (only live edges are uploaded). The focus's own links light
 * up; links between things related to the focus keep their colour; the rest dims with the nodes.
 */
export function Edges({ shared, version }: { shared: SceneShared; version: number }) {
  const cap = shared.store.buffers.edgeKind.length;
  const { geometry, material, attrs, pairs } = useMemo(() => {
    const g = new THREE.BufferGeometry();
    const attr = (size: number) => new THREE.BufferAttribute(new Float32Array(2 * cap * size), size).setUsage(THREE.DynamicDrawUsage);
    const attrs = { position: attr(3), other: attr(3), spanA: attr(4), spanB: attr(4), imp: attr(2), hi: attr(3), look: attr(4) };
    g.setAttribute('position', attrs.position);
    g.setAttribute('aOther', attrs.other);
    g.setAttribute('aSpanA', attrs.spanA);
    g.setAttribute('aSpanB', attrs.spanB);
    g.setAttribute('aImp', attrs.imp);
    g.setAttribute('aHiA', attrs.hi);
    g.setAttribute('aLook', attrs.look);
    g.setDrawRange(0, 0);
    const material = new THREE.ShaderMaterial({
      vertexShader: EDGE_VERTEX,
      fragmentShader: EDGE_FRAGMENT,
      uniforms: shared.uniforms,
      transparent: true,
      depthWrite: false,
      blending: THREE.AdditiveBlending,
    });
    // Packed pairs of node slots (vertex 2i = end a, 2i + 1 = end b) and how many are live.
    return { geometry: g, material, attrs, pairs: { slots: new Uint32Array(2 * cap), count: 0 } };
  }, [shared, cap]);
  useEffect(
    () => () => {
      geometry.dispose();
      material.dispose();
    },
    [geometry, material],
  );
  useEffect(() => {
    shared.dirty.edgesMeta = true;
  }, [shared, version]);

  useFrame(() => {
    const d = shared.dirty;
    const b = shared.store.buffers;
    const upload = (a: THREE.BufferAttribute, floatsPerEdge: number) => {
      a.clearUpdateRanges();
      a.addUpdateRange(0, pairs.count * floatsPerEdge);
      a.needsUpdate = true;
    };
    if (d.edgesMeta) {
      d.edgesMeta = false;
      d.edgesPos = true;
      let n = 0;
      const rgb = new Float32Array(3);
      const [spanA, spanB, imp, hi, look] = [attrs.spanA, attrs.spanB, attrs.imp, attrs.hi, attrs.look].map((a) => a.array as Float32Array);
      for (let k = 0; k < cap; k++) {
        const kind = b.edgeKind[k]!;
        if (kind === EMPTY_EDGE) continue;
        const ends = [b.edgePairs[2 * k]!, b.edgePairs[2 * k + 1]!];
        pairs.slots[2 * n] = ends[0]!;
        pairs.slots[2 * n + 1] = ends[1]!;
        const ofFocus = shared.hi[ends[0]!] === 2 || shared.hi[ends[1]!] === 2 ? 1 : shared.hi[ends[0]!]! > 0 && shared.hi[ends[1]!]! > 0 ? 0.5 : 0;
        for (let e = 0; e < 2; e++) {
          const v = 2 * n + e;
          const self = ends[e]!;
          const other = ends[1 - e]!;
          for (const [arr, s] of [
            [spanA!, self],
            [spanB!, other],
          ] as const) {
            arr[4 * v] = b.firstDay[s]!;
            arr[4 * v + 1] = b.lastDay[s]!;
            arr[4 * v + 2] = b.typeIndex[s]!;
            arr[4 * v + 3] = b.lod[s]!;
          }
          imp![2 * v] = shared.imp[self]!;
          imp![2 * v + 1] = shared.imp[other]!;
          hi![3 * v] = shared.hi[self]!;
          hi![3 * v + 1] = shared.hi[other]!;
          hi![3 * v + 2] = ofFocus;
          typeColor(b.typeIndex[self]!, rgb, 0);
          look!.set(rgb, 4 * v);
          look![4 * v + 3] = ALPHA[kind]!;
        }
        n++;
      }
      pairs.count = n;
      geometry.setDrawRange(0, 2 * n);
      upload(attrs.spanA, 8);
      upload(attrs.spanB, 8);
      upload(attrs.imp, 4);
      upload(attrs.hi, 6);
      upload(attrs.look, 8);
    }
    if (d.edgesPos) {
      d.edgesPos = false;
      const pos = attrs.position.array as Float32Array;
      const other = attrs.other.array as Float32Array;
      const c = shared.cur;
      for (let i = 0; i < pairs.count; i++) {
        const a = pairs.slots[2 * i]!;
        const z = pairs.slots[2 * i + 1]!;
        for (let j = 0; j < 3; j++) {
          pos[6 * i + j] = other[6 * i + 3 + j] = c[3 * a + j]!;
          pos[6 * i + 3 + j] = other[6 * i + j] = c[3 * z + j]!;
        }
      }
      upload(attrs.position, 6);
      upload(attrs.other, 6);
    }
  }, -1);

  return <lineSegments geometry={geometry} material={material} frustumCulled={false} renderOrder={1} />;
}
