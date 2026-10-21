import { useEffect, useMemo } from 'react';
import * as THREE from 'three';
import { ageOfArc, arcOf, spiralPoint } from '../spiral';
import { THEME } from '../theme';
import { ARM_FRAGMENT, ARM_VERTEX, GLOW_FRAGMENT, GLOW_VERTEX, type SceneUniforms } from './shaders';

/** Ribbon vertices along the arm from today (`u = 0`) to `uMax`, hue running along it, fading outward. */
function armGeometry(uMax: number): THREE.BufferGeometry {
  const { width, segmentsPerUnit, intensity } = THEME.arm;
  const steps = Math.max(2, Math.ceil(uMax * segmentsPerUnit));
  const pos = new Float32Array(6 * (steps + 1));
  const color = new Float32Array(6 * (steps + 1));
  const age = new Float32Array(2 * (steps + 1));
  const side = new Float32Array(2 * (steps + 1));
  const p = new Float32Array(6);
  const c = new THREE.Color();
  for (let i = 0; i <= steps; i++) {
    const u = (uMax * i) / steps;
    spiralPoint(u, p, 0);
    spiralPoint(u + 0.01, p, 1);
    // Across the ribbon, in the disc plane.
    let nx = -(p[5]! - p[2]!);
    let nz = p[3]! - p[0]!;
    const len = Math.hypot(nx, nz) || 1;
    nx = (nx / len) * (width / 2);
    nz = (nz / len) * (width / 2);
    pos.set([p[0]! + nx, 0, p[2]! + nz, p[0]! - nx, 0, p[2]! - nz], 6 * i);
    const t = u / Math.max(uMax, 1);
    c.setHSL(0.02 + 0.8 * t, 0.75, 0.58);
    const k = intensity * (1 - 0.8 * t);
    color.set([c.r * k, c.g * k, c.b * k, c.r * k, c.g * k, c.b * k], 6 * i);
    age.fill(ageOfArc(u), 2 * i, 2 * i + 2);
    side.set([1, -1], 2 * i);
  }
  const index: number[] = [];
  for (let i = 0; i < steps; i++) index.push(2 * i, 2 * i + 1, 2 * i + 2, 2 * i + 1, 2 * i + 3, 2 * i + 2);
  const g = new THREE.BufferGeometry();
  g.setAttribute('position', new THREE.BufferAttribute(pos, 3));
  g.setAttribute('aColor', new THREE.BufferAttribute(color, 3));
  g.setAttribute('aAge', new THREE.BufferAttribute(age, 1));
  g.setAttribute('aSide', new THREE.BufferAttribute(side, 1));
  g.setIndex(index);
  return g;
}

/** The rainbow arm of the spiral of time and the faint glow of the disc around today. */
export function Arm({ uniforms, oldestAge }: { uniforms: SceneUniforms; oldestAge: number }) {
  // Rebuilt only when the loaded spiral gains a whole unit of arc.
  const uMax = Math.ceil(arcOf(oldestAge)) + 1;
  const arm = useMemo(() => {
    const material = new THREE.ShaderMaterial({
      vertexShader: ARM_VERTEX,
      fragmentShader: ARM_FRAGMENT,
      uniforms: { uFrom: uniforms.uFrom, uTo: uniforms.uTo, uToday: uniforms.uToday },
      transparent: true,
      depthWrite: false,
      blending: THREE.AdditiveBlending,
      side: THREE.DoubleSide,
    });
    return { geometry: armGeometry(uMax), material };
  }, [uniforms, uMax]);
  const radius = useMemo(() => {
    const p = new Float32Array(3);
    spiralPoint(uMax, p, 0);
    return Math.max(30, 1.25 * Math.hypot(p[0]!, p[2]!));
  }, [uMax]);
  const glow = useMemo(
    () =>
      new THREE.ShaderMaterial({
        vertexShader: GLOW_VERTEX,
        fragmentShader: GLOW_FRAGMENT,
        uniforms: { uColor: { value: new THREE.Color(THEME.glow) } },
        transparent: true,
        depthWrite: false,
        side: THREE.DoubleSide,
      }),
    [],
  );
  useEffect(
    () => () => {
      arm.geometry.dispose();
      arm.material.dispose();
    },
    [arm],
  );
  useEffect(() => () => glow.dispose(), [glow]);

  return (
    <>
      <mesh rotation-x={-Math.PI / 2} position-y={-0.05} scale={radius} material={glow} renderOrder={-1}>
        <planeGeometry args={[2, 2]} />
      </mesh>
      <mesh geometry={arm.geometry} material={arm.material} frustumCulled={false} renderOrder={0} />
    </>
  );
}
