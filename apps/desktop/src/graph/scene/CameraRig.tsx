import { useFrame, useThree } from '@react-three/fiber';
import CameraControls from 'camera-controls';
import { useEffect, useMemo, useRef } from 'react';
import * as THREE from 'three';
import { wheelToAction } from '../input';
import { nearestSlot } from '../labels';
import { cameraTarget, type NavAction, type NavState } from '../nav';
import { ageAtPoint } from '../spiral';
import type { SceneShared } from './GraphCanvas';

CameraControls.install({
  THREE: {
    Vector2: THREE.Vector2,
    Vector3: THREE.Vector3,
    Vector4: THREE.Vector4,
    Quaternion: THREE.Quaternion,
    Matrix4: THREE.Matrix4,
    Spherical: THREE.Spherical,
    Box3: THREE.Box3,
    Sphere: THREE.Sphere,
    Raycaster: THREE.Raycaster,
  },
});

type V3 = [number, number, number];
const PICK_PX = 12;
const CLICK_PX = 4;
const DEG = Math.PI / 180;
/** Pinch gain (a pinch reports small deltas) and pan speed (per pixel, scaled by the camera distance). */
// shortcut: gains tuned on the owner bench (Task 12).
const PINCH_GAIN = 3;
const PAN_PER_PX = 0.0015;
/** The first view: from above, slightly in front of the disc. */
const DEFAULT_DIR = new THREE.Vector3(0, 0.77, 0.64);

/**
 * The camera: flies to the navigation's target, orbits on drag (never exactly edge-on), pans on right-drag or
 * ⇧-drag, dollies to the cursor on pinch or a notched wheel; a two-finger scroll moves the time cursor. Clicks
 * pick the nearest visible node on the CPU (no GPU readback).
 */
export function CameraRig(p: {
  shared: SceneShared;
  nav: NavState;
  dispatch: (a: NavAction) => void;
  reduced: boolean;
  positionOf: (id: string) => V3 | null;
  radius: number;
}) {
  const { shared, nav } = p;
  const camera = useThree((t) => t.camera);
  const gl = useThree((t) => t.gl);
  const invalidate = useThree((t) => t.invalidate);
  const latest = useRef(p);
  latest.current = p;

  const controls = useMemo(() => {
    const c = new CameraControls(camera as THREE.PerspectiveCamera, gl.domElement);
    c.smoothTime = 0.25;
    c.draggingSmoothTime = 0.08;
    c.minPolarAngle = 15 * DEG;
    c.maxPolarAngle = 165 * DEG;
    c.minDistance = 1.5;
    c.maxDistance = 900;
    c.dollyToCursor = true;
    c.mouseButtons.left = CameraControls.ACTION.ROTATE;
    c.mouseButtons.right = CameraControls.ACTION.TRUCK;
    c.mouseButtons.middle = CameraControls.ACTION.DOLLY;
    c.mouseButtons.wheel = CameraControls.ACTION.DOLLY;
    return c;
  }, [camera, gl]);
  useEffect(() => () => controls.dispose(), [controls]);

  useEffect(() => {
    const on = () => invalidate();
    controls.addEventListener('update', on);
    controls.addEventListener('control', on);
    return () => {
      controls.removeEventListener('update', on);
      controls.removeEventListener('control', on);
    };
  }, [controls, invalidate]);

  useFrame((_, delta) => {
    // On demand, `delta` includes the rest before this frame: unclamped, a flight from rest would end in one step.
    if (controls.update(Math.min(delta, 1 / 30))) invalidate();
    camera.getWorldPosition(shared.camPos);
    const u = shared.uniforms.uCamPos.value;
    u[0] = shared.camPos.x;
    u[1] = shared.camPos.y;
    u[2] = shared.camPos.z;
  }, -3);

  // Fly to the focus (overview: the arm at the time cursor), keeping the current viewing direction.
  const focus = nav.stack[nav.stack.length - 1]!;
  const ring = Math.round(p.radius / 8);
  const focusKey = focus.level === 'overview' ? `overview:${nav.timeAge}:${ring}` : `${focus.level}:${focus.id}`;
  /** The ring count of the last overview flight (null when the last flight was to a focus). */
  const lastOverview = useRef<number | null>(null);
  useEffect(() => {
    const l = latest.current;
    const { target, distance } = cameraTarget(l.nav, { of: l.positionOf, radius: l.radius });
    const overview = focus.level === 'overview';
    // Along time in the overview the camera slides with the cursor, keeping the owner's zoom and angle.
    if (overview && lastOverview.current === ring) {
      void controls.moveTo(target[0], target[1], target[2], !l.reduced);
      invalidate();
      return;
    }
    lastOverview.current = overview ? ring : null;
    const pos = controls.getPosition(new THREE.Vector3(), true);
    const tgt = controls.getTarget(new THREE.Vector3(), true);
    const dir = pos.sub(tgt);
    if (dir.lengthSq() < 1e-6) dir.copy(DEFAULT_DIR);
    dir.normalize().multiplyScalar(distance);
    void controls.setLookAt(target[0] + dir.x, target[1] + dir.y, target[2] + dir.z, target[0], target[1], target[2], !l.reduced);
    invalidate();
    // eslint-disable-next-line react-hooks/exhaustive-deps -- the key says when to fly
  }, [controls, focusKey, invalidate]);

  // Pointer and wheel, on the canvas's parent in the capture phase (before camera-controls sees them).
  useEffect(() => {
    const el = gl.domElement;
    const host = el.parentElement ?? el;
    let down: { x: number; y: number; button: number } | null = null;
    let pending: { x: number; y: number } | null = null;
    let frame = 0;
    const local = (e: MouseEvent) => {
      const r = el.getBoundingClientRect();
      return { x: e.clientX - r.left, y: e.clientY - r.top };
    };
    const pick = (x: number, y: number) => nearestSlot(shared.projected, shared.store.capacity, (s) => shared.visible(s), x, y, PICK_PX);

    // camera-controls zooms the lens on a pinch (`ctrlKey`): it gets a plain wheel event instead, so it dollies to the cursor.
    const synthetic = new WeakSet<Event>();
    const onWheel = (e: WheelEvent) => {
      if (synthetic.has(e)) return;
      const a = wheelToAction({ deltaX: e.deltaX, deltaY: e.deltaY, ctrlKey: e.ctrlKey, altKey: e.altKey, deltaMode: e.deltaMode, wheelDeltaY: (e as WheelEvent & { wheelDeltaY?: number }).wheelDeltaY });
      // A dolly goes on to camera-controls (to the cursor); scrub and pan are ours.
      if (a.type === 'dolly') {
        if (e.ctrlKey) {
          e.preventDefault();
          e.stopPropagation();
          const w = new WheelEvent('wheel', { deltaY: a.delta * PINCH_GAIN, clientX: e.clientX, clientY: e.clientY, bubbles: true, cancelable: true });
          synthetic.add(w);
          el.dispatchEvent(w);
        }
        return;
      }
      e.preventDefault();
      e.stopPropagation();
      if (a.type === 'pan') void controls.truck(a.dx * PAN_PER_PX * controls.distance, a.dy * PAN_PER_PX * controls.distance, !latest.current.reduced);
      else latest.current.dispatch(a as NavAction);
    };
    const onDown = (e: PointerEvent) => {
      if (e.button === 3) {
        e.preventDefault();
        latest.current.dispatch({ type: 'back' });
        return;
      }
      if (e.button === 0 && e.shiftKey) controls.mouseButtons.left = CameraControls.ACTION.TRUCK;
      down = { ...local(e), button: e.button };
    };
    const onUp = (e: PointerEvent) => {
      controls.mouseButtons.left = CameraControls.ACTION.ROTATE;
      const d = down;
      down = null;
      if (!d || d.button !== 0) return;
      const { x, y } = local(e);
      if (Math.hypot(x - d.x, y - d.y) > CLICK_PX) return;
      const s = pick(x, y);
      if (s !== null) latest.current.dispatch({ type: 'select', id: shared.store.node(s).id });
    };
    const onDouble = (e: MouseEvent) => {
      const { x, y } = local(e);
      if (pick(x, y) !== null) return;
      const l = latest.current;
      if (l.nav.stack.length === 1) {
        // Where the click meets the disc: that day becomes the time cursor.
        const ndc = new THREE.Vector2((x / el.clientWidth) * 2 - 1, -(y / el.clientHeight) * 2 + 1);
        const ray = new THREE.Raycaster();
        ray.setFromCamera(ndc, camera);
        const hit = ray.ray.intersectPlane(new THREE.Plane(new THREE.Vector3(0, 1, 0), 0), new THREE.Vector3());
        if (hit) l.dispatch({ type: 'scrub', delta: ageAtPoint(hit.x, hit.z) - l.nav.timeAge });
      }
      l.dispatch({ type: 'zoomIn' });
    };
    const onMove = (e: PointerEvent) => {
      if (down) return;
      pending = local(e);
      if (frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        if (!pending) return;
        const s = pick(pending.x, pending.y);
        if (s !== shared.hovered) {
          shared.hovered = s;
          shared.uniforms.uHover.value = s ?? -1;
          el.style.cursor = s === null ? '' : 'pointer';
          invalidate();
        }
      });
    };
    const onLeave = () => {
      pending = null;
      if (shared.hovered !== null) {
        shared.hovered = null;
        shared.uniforms.uHover.value = -1;
        el.style.cursor = '';
        invalidate();
      }
    };
    host.addEventListener('wheel', onWheel, { capture: true, passive: false });
    host.addEventListener('pointerdown', onDown, { capture: true });
    host.addEventListener('pointerup', onUp, { capture: true });
    host.addEventListener('pointermove', onMove);
    host.addEventListener('pointerleave', onLeave);
    host.addEventListener('dblclick', onDouble);
    return () => {
      if (frame) cancelAnimationFrame(frame);
      host.removeEventListener('wheel', onWheel, { capture: true });
      host.removeEventListener('pointerdown', onDown, { capture: true });
      host.removeEventListener('pointerup', onUp, { capture: true });
      host.removeEventListener('pointermove', onMove);
      host.removeEventListener('pointerleave', onLeave);
      host.removeEventListener('dblclick', onDouble);
    };
  }, [gl, camera, controls, shared, invalidate]);

  return null;
}
