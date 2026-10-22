import { useFrame } from '@react-three/fiber';
import { useEffect, useMemo } from 'react';
import * as THREE from 'three';
import { typeColor, typeSize } from '../theme';
import type { SceneShared } from './GraphCanvas';
import { NODE_FRAGMENT, NODE_VERTEX } from './shaders';

/** Every node in one instanced draw call: camera-facing glowing quads read straight from the store's buffers. */
export function Nodes({ shared, version }: { shared: SceneShared; version: number }) {
  const n = shared.store.capacity;
  const { geometry, material, attrs } = useMemo(() => {
    const quad = new THREE.PlaneGeometry(1, 1);
    const g = new THREE.InstancedBufferGeometry();
    g.index = quad.index;
    g.setAttribute('position', quad.getAttribute('position'));
    const attr = (array: Float32Array, size: number) => new THREE.InstancedBufferAttribute(array, size).setUsage(THREE.DynamicDrawUsage);
    const attrs = {
      pos: attr(shared.cur, 3),
      span: attr(new Float32Array(4 * n), 4),
      look: attr(new Float32Array(4 * n), 4),
      meta: attr(new Float32Array(3 * n), 3),
    };
    g.setAttribute('aPos', attrs.pos);
    g.setAttribute('aSpan', attrs.span);
    g.setAttribute('aLook', attrs.look);
    g.setAttribute('aMeta', attrs.meta);
    g.instanceCount = n;
    const material = new THREE.ShaderMaterial({
      vertexShader: NODE_VERTEX,
      fragmentShader: NODE_FRAGMENT,
      uniforms: shared.uniforms,
      transparent: true,
      depthWrite: false,
      blending: THREE.AdditiveBlending,
    });
    return { geometry: g, material, attrs };
  }, [shared, n]);
  useEffect(
    () => () => {
      geometry.dispose();
      material.dispose();
    },
    [geometry, material],
  );
  useEffect(() => {
    shared.dirty.nodesMeta = true;
  }, [shared, version]);

  useFrame(() => {
    const d = shared.dirty;
    if (d.nodesMeta) {
      d.nodesMeta = false;
      const b = shared.store.buffers;
      const span = attrs.span.array as Float32Array;
      const look = attrs.look.array as Float32Array;
      const meta = attrs.meta.array as Float32Array;
      const rgb = new Float32Array(3);
      for (let s = 0; s < n; s++) {
        const t = b.typeIndex[s]!;
        span[4 * s] = b.firstDay[s]!;
        span[4 * s + 1] = b.lastDay[s]!;
        span[4 * s + 2] = t;
        span[4 * s + 3] = b.lod[s]!;
        typeColor(t, rgb, 0);
        look.set(rgb, 4 * s);
        look[4 * s + 3] = typeSize(t, b.importance[s]!);
        meta[3 * s] = shared.imp[s]!;
        meta[3 * s + 1] = b.flags[s]!;
        meta[3 * s + 2] = shared.hi[s]!;
      }
      attrs.span.needsUpdate = attrs.look.needsUpdate = attrs.meta.needsUpdate = true;
    }
    if (d.nodesPos) {
      d.nodesPos = false;
      attrs.pos.needsUpdate = true;
    }
  }, -1);

  return <mesh geometry={geometry} material={material} frustumCulled={false} renderOrder={2} />;
}
