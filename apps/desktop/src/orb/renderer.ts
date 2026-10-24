import * as THREE from 'three';
import { BEAD, PUPIL, type EyeStyle, type OrbTier, type OrbUniforms, type Rgb } from './look';
import {
  BLUR_FRAGMENT,
  BRIGHT_FRAGMENT,
  COMPOSITE_FRAGMENT,
  FULLSCREEN_VERTEX,
  ORB_FRAGMENT,
  TIER_DEFINES,
} from './shaders';

/** What a frame needs besides the glided uniforms. */
export interface FrameInput {
  u: OrbUniforms;
  /** Seconds of animated time (frozen when nothing animates). */
  time: number;
  /** Integrated angles (rad): volume spin, Du marks, beads. */
  spin: number;
  markAngle: number;
  beadAngle: number;
  sparkAngle: number;
  voice: number;
  /** Breathing scale, lids after a blink, happy blend and bounce, error shake. */
  scale: number;
  /** A dropped file (`dropLook.ts`): the gulp's squash (x, y), the lean toward the file, the mouth. */
  squash: readonly [number, number];
  shift: readonly [number, number];
  mouth: number;
  open: number;
  happy: number;
  bounce: number;
  shake: number;
  accent: readonly [Rgb, Rgb];
  eyes: EyeStyle;
}

const EYE_INDEX: Record<EyeStyle, number> = { almond: 0, soft: 1, pills: 2 };
/** Warm white of the eyes, just under the bloom threshold: crisp, not haloed. */
const WHITE: Rgb = [0.98, 0.96, 0.94];

/** Smooth value noise, period 16 cells, baked into a 64³ texture (one fetch per octave). */
function noiseTexture(): THREE.Data3DTexture {
  const P = 16;
  const N = 64;
  const S = N / P;
  let seed = 7;
  const rand = () => {
    seed = (seed * 16807) % 2147483647;
    return seed / 2147483647;
  };
  const lattice = new Float32Array(P * P * P).map(rand);
  const at = (x: number, y: number, z: number) => lattice[(x % P) + (y % P) * P + (z % P) * P * P]!;
  const fade = (t: number) => t * t * t * (t * (t * 6 - 15) + 10);
  const data = new Uint8Array(N * N * N);
  for (let z = 0; z < N; z++)
    for (let y = 0; y < N; y++)
      for (let x = 0; x < N; x++) {
        const [ix, iy, iz] = [Math.floor(x / S), Math.floor(y / S), Math.floor(z / S)];
        const [fx, fy, fz] = [fade((x % S) / S), fade((y % S) / S), fade((z % S) / S)];
        const lerp = (a: number, b: number, t: number) => a + (b - a) * t;
        const v = lerp(
          lerp(lerp(at(ix, iy, iz), at(ix + 1, iy, iz), fx), lerp(at(ix, iy + 1, iz), at(ix + 1, iy + 1, iz), fx), fy),
          lerp(
            lerp(at(ix, iy, iz + 1), at(ix + 1, iy, iz + 1), fx),
            lerp(at(ix, iy + 1, iz + 1), at(ix + 1, iy + 1, iz + 1), fx),
            fy,
          ),
          fz,
        );
        data[x + y * N + z * N * N] = Math.round(v * 255);
      }
  const tex = new THREE.Data3DTexture(data, N, N, N);
  tex.format = THREE.RedFormat;
  tex.type = THREE.UnsignedByteType;
  tex.minFilter = THREE.LinearFilter;
  tex.magFilter = THREE.LinearFilter;
  tex.wrapS = tex.wrapT = tex.wrapR = THREE.RepeatWrapping;
  tex.unpackAlignment = 1;
  tex.needsUpdate = true;
  return tex;
}

const vec3 = (c: Rgb) => new THREE.Vector3(c[0], c[1], c[2]);

/**
 * The orb's three.js pipeline: scene pass (HDR, premultiplied), bloom at ¼ (and ⅛ on the
 * high tier), composite to the canvas. Draws only when `render` is called.
 */
export class OrbRenderer {
  private readonly renderer: THREE.WebGLRenderer;
  private readonly camera = new THREE.OrthographicCamera(-1, 1, 1, -1, 0, 1);
  private readonly scene = new THREE.Scene();
  private readonly quad: THREE.Mesh;
  private readonly orb: THREE.RawShaderMaterial;
  private readonly bright: THREE.RawShaderMaterial;
  private readonly blur: THREE.RawShaderMaterial;
  private readonly composite: THREE.RawShaderMaterial;
  private readonly noise = noiseTexture();
  private targets: THREE.WebGLRenderTarget[] = [];
  private frame = 0;

  constructor(
    canvas: HTMLCanvasElement,
    context: WebGL2RenderingContext,
    private readonly tier: OrbTier,
  ) {
    this.renderer = new THREE.WebGLRenderer({
      canvas,
      context,
      alpha: true,
      premultipliedAlpha: true,
      // Edges are anti-aliased analytically in the shader, at full device resolution.
      antialias: false,
      depth: false,
      stencil: false,
      powerPreference: 'low-power',
    });
    this.renderer.setClearColor(0x000000, 0);
    this.renderer.autoClear = false;
    const geometry = new THREE.BufferGeometry();
    // One triangle covering the viewport.
    geometry.setAttribute('position', new THREE.Float32BufferAttribute([-1, -1, 0, 3, -1, 0, -1, 3, 0], 3));
    const material = (fragmentShader: string, uniforms: Record<string, THREE.IUniform>, defines = {}) =>
      new THREE.RawShaderMaterial({
        glslVersion: THREE.GLSL3,
        vertexShader: FULLSCREEN_VERTEX,
        fragmentShader,
        uniforms,
        defines,
        depthTest: false,
        depthWrite: false,
        transparent: false,
      });
    this.orb = material(
      ORB_FRAGMENT,
      {
        uNoise: { value: this.noise },
        uTime: { value: 0 },
        uSpin: { value: 0 },
        uEnergy: { value: 0 },
        uWob: { value: 0 },
        uVoice: { value: 0 },
        uScale: { value: new THREE.Vector2(1, 1) },
        uShake: { value: 0 },
        uShift: { value: new THREE.Vector2() },
        uMouth: { value: 0 },
        uLook: { value: new THREE.Vector2() },
        uA1: { value: new THREE.Vector3() },
        uA2: { value: new THREE.Vector3() },
        uTone: { value: new THREE.Vector3(1, 1, 1) },
        uWhite: { value: vec3(WHITE) },
        uPupil: { value: vec3(PUPIL) },
        uBead: { value: vec3(BEAD) },
        uToneAmt: { value: 0 },
        uIris: { value: 0 },
        uMarks: { value: 0 },
        uMarkAngle: { value: 0 },
        uOpen: { value: 1 },
        uSquint: { value: 0 },
        uDim: { value: 0 },
        uSat: { value: 1 },
        uHappy: { value: 0 },
        uBounce: { value: 0 },
        uBeads: { value: 0 },
        uBeadAngle: { value: 0 },
        uSparks: { value: 0 },
        uSparkAngle: { value: 0 },
        uEyes: { value: 0 },
      },
      TIER_DEFINES[tier],
    );
    this.bright = material(BRIGHT_FRAGMENT, { uSrc: { value: null }, uTexel: { value: new THREE.Vector2() } });
    this.blur = material(BLUR_FRAGMENT, { uSrc: { value: null }, uDir: { value: new THREE.Vector2() } });
    this.composite = material(COMPOSITE_FRAGMENT, {
      uScene: { value: null },
      uBloomA: { value: null },
      uBloomB: { value: null },
      uBloom: { value: 1 },
      uFrame: { value: 0 },
    });
    this.quad = new THREE.Mesh(geometry, this.orb);
    this.quad.frustumCulled = false;
    this.scene.add(this.quad);
  }

  /** Sizes the canvas (CSS pixels) at the device resolution, capped at 2×. */
  resize(width: number, height: number, dpr: number) {
    this.renderer.setPixelRatio(Math.min(dpr, 2));
    this.renderer.setSize(width, height, false);
    for (const t of this.targets) t.dispose();
    const size = this.renderer.getDrawingBufferSize(new THREE.Vector2());
    const rt = (w: number, h: number) =>
      new THREE.WebGLRenderTarget(Math.max(1, Math.round(w)), Math.max(1, Math.round(h)), {
        type: THREE.HalfFloatType,
        depthBuffer: false,
        minFilter: THREE.LinearFilter,
        magFilter: THREE.LinearFilter,
      });
    const levels = this.tier === 'high' ? [4, 8] : [4];
    this.targets = [rt(size.x, size.y), ...levels.flatMap((d) => [rt(size.x / d, size.y / d), rt(size.x / d, size.y / d)])];
  }

  private pass(material: THREE.RawShaderMaterial, target: THREE.WebGLRenderTarget | null) {
    this.quad.material = material;
    this.renderer.setRenderTarget(target);
    this.renderer.clear();
    this.renderer.render(this.scene, this.camera);
  }

  render(f: FrameInput) {
    const [scene, a1, a2, b1, b2] = this.targets;
    if (!scene || !a1 || !a2) return;
    const o = this.orb.uniforms;
    const u = f.u;
    o.uTime!.value = f.time;
    o.uSpin!.value = f.spin;
    o.uEnergy!.value = u.energy;
    o.uWob!.value = u.wob;
    o.uVoice!.value = f.voice;
    (o.uScale!.value as THREE.Vector2).set(f.scale * f.squash[0], f.scale * f.squash[1]);
    o.uShake!.value = f.shake;
    (o.uShift!.value as THREE.Vector2).set(f.shift[0], f.shift[1]);
    o.uMouth!.value = f.mouth;
    (o.uLook!.value as THREE.Vector2).set(u.look[0], u.look[1]);
    (o.uA1!.value as THREE.Vector3).set(...f.accent[0]);
    (o.uA2!.value as THREE.Vector3).set(...f.accent[1]);
    (o.uTone!.value as THREE.Vector3).set(...u.tone);
    o.uToneAmt!.value = u.toneAmt;
    o.uIris!.value = u.iris;
    o.uMarks!.value = u.marks;
    o.uMarkAngle!.value = f.markAngle;
    o.uOpen!.value = f.open;
    o.uSquint!.value = u.squint;
    o.uDim!.value = u.dim;
    o.uSat!.value = u.sat;
    o.uHappy!.value = f.happy;
    o.uBounce!.value = f.bounce;
    o.uBeads!.value = u.beads;
    o.uBeadAngle!.value = f.beadAngle;
    o.uSparks!.value = u.sparks;
    o.uSparkAngle!.value = f.sparkAngle;
    o.uEyes!.value = EYE_INDEX[f.eyes];
    this.pass(this.orb, scene);

    // Bloom: bright pass to ¼, blur; on the high tier a wider ⅛ level from it.
    this.bright.uniforms.uSrc!.value = scene.texture;
    (this.bright.uniforms.uTexel!.value as THREE.Vector2).set(1 / scene.width, 1 / scene.height);
    this.pass(this.bright, a1);
    this.blurPair(a1, a2);
    let wide = a1;
    if (b1 && b2) {
      // A blur with no offset is a plain bilinear copy: the ¼ level halved.
      this.blur.uniforms.uSrc!.value = a1.texture;
      (this.blur.uniforms.uDir!.value as THREE.Vector2).set(0, 0);
      this.pass(this.blur, b1);
      this.blurPair(b1, b2);
      wide = b1;
    }
    const c = this.composite.uniforms;
    c.uScene!.value = scene.texture;
    c.uBloomA!.value = a1.texture;
    c.uBloomB!.value = wide.texture;
    c.uBloom!.value = b1 ? 0.55 : 0.7;
    c.uFrame!.value = this.frame++ % 64;
    this.pass(this.composite, null);
  }

  /** Horizontal then vertical blur, the result back in `src`. */
  private blurPair(src: THREE.WebGLRenderTarget, tmp: THREE.WebGLRenderTarget) {
    const dir = this.blur.uniforms.uDir!.value as THREE.Vector2;
    this.blur.uniforms.uSrc!.value = src.texture;
    dir.set(1 / src.width, 0);
    this.pass(this.blur, tmp);
    this.blur.uniforms.uSrc!.value = tmp.texture;
    dir.set(0, 1 / src.height);
    this.pass(this.blur, src);
  }

  dispose() {
    for (const t of this.targets) t.dispose();
    for (const m of [this.orb, this.bright, this.blur, this.composite]) m.dispose();
    this.quad.geometry.dispose();
    this.noise.dispose();
    this.renderer.dispose();
  }
}
