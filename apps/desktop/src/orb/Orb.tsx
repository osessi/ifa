import { useEffect, useMemo, useRef } from 'react';
import { Canvas, useFrame, useThree } from '@react-three/fiber';
import * as THREE from 'three';
import { ANIMATED_STATES, type OrbState } from './orbState';

/** Provisional palette and motion per state; final visual direction comes in step 10. */
const LOOK: Record<OrbState, { color: string; speed: number; amplitude: number }> = {
  sleeping: { color: '#6f7fb8', speed: 0, amplitude: 0 },
  listening: { color: '#4fc3c9', speed: 1.5, amplitude: 0.04 },
  thinking: { color: '#a78bfa', speed: 3, amplitude: 0.03 },
  acting: { color: '#60a5fa', speed: 4, amplitude: 0.05 },
  confirming: { color: '#fbbf24', speed: 2.5, amplitude: 0.06 },
  speaking: { color: '#4ade80', speed: 5, amplitude: 0.07 },
  error: { color: '#f87171', speed: 0, amplitude: 0 },
  offline: { color: '#6b7280', speed: 0, amplitude: 0 },
};

const VERTEX = /* glsl */ `
  varying vec3 vNormal;
  void main() {
    vNormal = normalize(normalMatrix * normal);
    gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0);
  }
`;

// Soft sphere: bright core fading into a fresnel glow at the rim.
const FRAGMENT = /* glsl */ `
  uniform vec3 uColor;
  uniform float uDim;
  varying vec3 vNormal;
  void main() {
    float rim = pow(1.0 - max(vNormal.z, 0.0), 2.0);
    vec3 core = uColor * (0.55 + 0.35 * vNormal.z);
    vec3 col = mix(core, uColor * 1.4, rim) * uDim;
    gl_FragColor = vec4(col, 0.92);
  }
`;

function Sphere({ state }: { state: OrbState }) {
  const group = useRef<THREE.Group>(null);
  const look = LOOK[state];
  const material = useMemo(
    () =>
      new THREE.ShaderMaterial({
        vertexShader: VERTEX,
        fragmentShader: FRAGMENT,
        transparent: true,
        uniforms: { uColor: { value: new THREE.Color() }, uDim: { value: 1 } },
      }),
    [],
  );
  useEffect(() => () => material.dispose(), [material]);

  const invalidate = useThree((t) => t.invalidate);

  // In `demand` mode nothing repaints by itself: apply the look, reset the pulse, then redraw.
  useEffect(() => {
    material.uniforms.uColor.value.set(look.color);
    material.uniforms.uDim.value = state === 'offline' ? 0.6 : 1;
    if (!ANIMATED_STATES.has(state)) group.current?.scale.setScalar(1);
    invalidate();
  }, [state, look.color, material, invalidate]);

  useFrame(({ clock }) => {
    if (!group.current) return;
    const s = 1 + Math.sin(clock.elapsedTime * look.speed) * look.amplitude;
    group.current.scale.setScalar(s);
  });

  const closed = state === 'sleeping' || state === 'offline';
  return (
    <group ref={group}>
      <mesh material={material}>
        <sphereGeometry args={[1, 48, 48]} />
      </mesh>
      {[-0.32, 0.32].map((x) => (
        <mesh key={x} position={[x, 0.12, 0.93]} scale={[1, closed ? 0.15 : 1, 1]}>
          <sphereGeometry args={[0.1, 16, 16]} />
          <meshBasicMaterial color="#10131f" />
        </mesh>
      ))}
    </group>
  );
}

interface OrbProps {
  state: OrbState;
  label: string;
  hint: string;
  onDragStart: () => void;
  onContextMenu: () => void;
  /** Round button at the orb's edge (shown on hover) opening the daily panel. */
  panelLabel: string;
  onOpenPanel: () => void;
  /** Ringing reminders, shown as a badge on that button (always visible when > 0). */
  badge: number;
}

/** The orb: a draggable transparent canvas. Renders on demand unless the state is active. */
export function Orb({
  state,
  label,
  hint,
  onDragStart,
  onContextMenu,
  panelLabel,
  onOpenPanel,
  badge,
}: OrbProps) {
  return (
    <div className="orb-wrap">
      <div
        className="orb"
        role="img"
        aria-label={label}
        title={`${label}\n${hint}`}
        data-orb-state={state}
        onMouseDown={(e) => {
          if (e.button === 0) onDragStart();
        }}
        onContextMenu={(e) => {
          e.preventDefault();
          onContextMenu();
        }}
      >
        <Canvas
          frameloop={ANIMATED_STATES.has(state) ? 'always' : 'demand'}
          dpr={[1, 2]}
          gl={{ alpha: true, antialias: true }}
          camera={{ position: [0, 0, 3.4], fov: 40 }}
          style={{ background: 'transparent', pointerEvents: 'none' }}
        >
          <Sphere state={state} />
        </Canvas>
      </div>
      <button
        type="button"
        className="orb-panel-btn"
        data-badge={badge > 0}
        aria-label={badge > 0 ? `${panelLabel} (${badge})` : panelLabel}
        title={panelLabel}
        // Not a drag of the orb.
        onMouseDown={(e) => e.stopPropagation()}
        onClick={onOpenPanel}
      >
        {badge > 0 ? (badge > 9 ? '9+' : badge) : '≡'}
      </button>
    </div>
  );
}
